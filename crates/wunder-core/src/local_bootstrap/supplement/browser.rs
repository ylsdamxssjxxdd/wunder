//! Bundled browser discovery and offline Playwright registry compatibility.

use super::windows;
use std::path::{Path, PathBuf};

/// Whether the running form may drive this bundled browser executable.
///
/// The Windows 7 line ships a 32-bit Supermium 150 (Chromium 150) under
/// `opt/browser` so Windows 7 gets a modern engine. Windows 10/11 local forms
/// run an x64 toolchain and use the system Edge/Chrome instead, but a Win7
/// supplement imported into the same WUNDER_HOME stays behind on upgrade. The
/// PE machine word separates the two without a marker file: the Win7 archive is
/// i386, while modern Chromium archives are x64/arm64.
///
/// On Linux AArch64 the system page size also decides: Chromium before
/// revision 1129 (Chromium 128) aborts PartitionAlloc when the kernel reports
/// 64 KiB pages, a layout some arm64 machines ship. Those packs must not be
/// launched; the caller falls back to a compatible or system browser.
pub fn bundled_browser_compatible(path: &Path) -> bool {
    accepts_bundled_browser(
        path,
        cfg!(windows).then_some(cfg!(target_vendor = "win7")),
        large_page_aarch64_host(),
    )
}

/// First Playwright Chromium revision with 64 KiB Linux AArch64 page support.
/// Chromium 128 changed PartitionAlloc's page constants to accept `1 << 16`.
const LARGE_PAGE_MIN_CHROMIUM_REVISION: u32 = 1129;

fn accepts_bundled_browser(path: &Path, legacy: Option<bool>, large_pages: bool) -> bool {
    if legacy.is_some_and(|win7| !windows::accepts_machine(path, win7)) {
        return false;
    }
    !(large_pages
        && chromium_revision_in_path(path)
            .is_some_and(|revision| revision < LARGE_PAGE_MIN_CHROMIUM_REVISION))
}

/// Playwright revision encoded in a registry path (`chromium-<revision>`), if
/// the browser was staged with one. Flat legacy layouts have no revision.
fn chromium_revision_in_path(path: &Path) -> Option<u32> {
    path.components().find_map(|component| {
        component
            .as_os_str()
            .to_str()?
            .strip_prefix("chromium-")?
            .parse()
            .ok()
    })
}

/// Whether this host runs Linux AArch64 with a system page larger than the
/// 16 KiB maximum Chromium before revision 1129 understands.
pub fn large_page_aarch64_host() -> bool {
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        // SAFETY: sysconf is thread-safe and has no preconditions.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        page_size > 16 * 1024
    }
    #[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
    {
        false
    }
}

/// Browser executable shipped in a supplement.
///
/// Packs stage the browser inside the Playwright browser-registry layout
/// (`opt/browser/chromium-<revision>/chrome-<platform>/chrome`) so a plain
/// `playwright.chromium.launch()` resolves it; older packs keep the bare
/// `opt/browser/chrome-linux64/chrome` layout, which stays a fallback.
pub fn bundled_browser_bin(roots: &[PathBuf]) -> Option<PathBuf> {
    bundled_browser_bin_with(roots, &|path| {
        path.is_file() && bundled_browser_compatible(path)
    })
}

fn bundled_browser_bin_with(roots: &[PathBuf], accepts: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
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
            .find(|path| accepts(path))
        {
            return Some(path);
        }
        registry_browser_dirs(&browser_root)
            .into_iter()
            .find_map(|dir| {
                layouts
                    .iter()
                    .map(|layout| dir.join(layout))
                    .find(|path| accepts(path))
            })
    })
}

/// First installed system browser, used when the supplement ships none.
///
/// Windows 10/11 always has Edge and may have Chrome; macOS has no system
/// Chromium guaranteed but Chrome/Edge in `/Applications` are the realistic
/// targets. Linux distros commonly ship Chromium (the `chromium` package on
/// Debian/Ubuntu, `chromium-browser` on RHEL/Fedora) or Chrome/Edge, and that
/// copy is patched for the host page size, so it is the right fallback when the
/// bundled build cannot run.
pub fn system_browser_bin() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let mut candidates = Vec::new();
        for base in [&program_files_x86, &program_files, &local_appdata]
            .into_iter()
            .flatten()
        {
            candidates.push(base.join("Microsoft/Edge/Application/msedge.exe"));
        }
        for base in [&program_files, &program_files_x86, &local_appdata]
            .into_iter()
            .flatten()
        {
            candidates.push(base.join("Google/Chrome/Application/chrome.exe"));
        }
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .or_else(|| {
                let path = std::env::var_os("PATH")?;
                ["msedge.exe", "chrome.exe"].iter().find_map(|name| {
                    std::env::split_paths(&path)
                        .filter(|dir| dir.is_absolute())
                        .map(|dir| dir.join(name))
                        .find(|exe| exe.is_file())
                })
            })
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
    #[cfg(target_os = "linux")]
    {
        linux_system_browser_paths()
            .into_iter()
            .find(|path| path.is_file())
    }
    #[cfg(all(not(windows), not(target_os = "macos"), not(target_os = "linux")))]
    {
        None
    }
}

/// Conventional Linux install locations, most specific desktop browser first.
/// `chromium-browser` on Debian/Ubuntu is a wrapper script that eventually
/// execs the real binary, which Playwright accepts as an executable path.
#[cfg(target_os = "linux")]
fn linux_system_browser_paths() -> Vec<PathBuf> {
    [
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/lib64/chromium-browser/chromium-browser",
        "/usr/lib/chromium-browser/chromium-browser",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/opt/google/chrome/chrome",
        "/usr/bin/microsoft-edge",
        "/usr/bin/microsoft-edge-stable",
        "/snap/bin/chromium",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect()
}

/// Directory names a Playwright registry entry may use for the browser tree.
///
/// Playwright 1.40-era packs used the archive naming (`chrome-win`/`chrome-linux`);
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
        // An arbitrary old registry entry is not a new driver build. Windows
        // uses the embedded Python adapter for flat packs and Edge instead
        // of requiring the developer-mode privilege to create symlinks.
        linked_browser_registry(root, revision.as_deref())
    })
}

fn has_registry_browser_with(root: &Path, accepts: &dyn Fn(&Path) -> bool) -> bool {
    registry_browser_dirs(root).iter().any(|entry| {
        PLAYWRIGHT_PLATFORM_DIRS.iter().any(|dir| {
            let exe = entry.join(dir).join(PLAYWRIGHT_BROWSER_EXE);
            exe.is_file() && accepts(&exe)
        })
    })
}

/// Whether `root` already resolves the bundled driver's chromium revision.
/// Without a readable driver revision there is nothing to compare against, so
/// any usable registry entry keeps the previous behaviour.
fn registry_resolves_browser(root: &Path, revision: Option<&str>) -> bool {
    registry_resolves_browser_with(root, revision, &bundled_browser_compatible)
}

fn registry_resolves_browser_with(
    root: &Path,
    revision: Option<&str>,
    accepts: &dyn Fn(&Path) -> bool,
) -> bool {
    match revision {
        Some(revision) => {
            let entry = root.join(format!("chromium-{revision}"));
            PLAYWRIGHT_PLATFORM_DIRS.iter().any(|dir| {
                let exe = entry.join(dir).join(PLAYWRIGHT_BROWSER_EXE);
                exe.is_file() && accepts(&exe)
            })
        }
        None => has_registry_browser_with(root, accepts),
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
    if cfg!(windows) {
        return None;
    }
    let revision = revision?;
    let bundled = bundled_browser_dir(root)?;
    let entry = format!("chromium-{revision}");
    // Link every platform name the two driver generations resolve: Playwright
    // 1.40 asks for `chrome-win`/`chrome-linux`, modern Chromium for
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
/// naming (`chromium-<revision>/chrome-linux64`).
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

pub(super) fn configure_browser_env(roots: &[PathBuf], browser_override: Option<&Path>) {
    // On Windows the embedded Python adapter passes an executable directly.
    // A revision directory alone cannot represent Edge or recent Playwright's
    // separate headless shell, and a flat Chrome pack requires no junction.
    if !cfg!(windows) {
        if let Some(path) =
            bundled_playwright_browsers_path(std::env::var_os("PLAYWRIGHT_BROWSERS_PATH"), roots)
        {
            std::env::set_var("PLAYWRIGHT_BROWSERS_PATH", path);
        }
    }
    let bundled = bundled_browser_bin(roots);
    if cfg!(target_vendor = "win7")
        && bundled.is_some()
        && std::env::var_os("PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS").is_none()
    {
        std::env::set_var("PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS", "1");
    }
    if cfg!(windows) {
        std::env::set_var(
            "WUNDER_BUNDLED_BROWSER",
            if bundled.is_some() { "1" } else { "0" },
        );
    }

    // Desktop refreshes this after imports and settings changes. Distinguish
    // our previous value from a caller's environment and clear it when stale.
    static LAST_BROWSER: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    let mut last = LAST_BROWSER.lock().unwrap_or_else(|e| e.into_inner());
    let current = std::env::var_os("WUNDER_BROWSER_BIN");
    if browser_override.is_none()
        && current.as_ref().is_some_and(|s| !s.is_empty())
        && current.as_deref() != last.as_deref().map(Path::as_os_str)
    {
        return;
    }
    let selected = browser_override
        .map(Path::to_path_buf)
        .or(bundled)
        .or_else(system_browser_bin);
    if let Some(path) = &selected {
        std::env::set_var("WUNDER_BROWSER_BIN", path);
    } else if last.is_some() {
        std::env::remove_var("WUNDER_BROWSER_BIN");
    }
    *last = selected;
}

#[cfg(test)]
mod tests {
    use super::super::windows::{pe_machine, PE_MACHINE_AMD64, PE_MACHINE_I386};
    use super::{
        accepts_bundled_browser, bundled_browser_bin_with, registry_resolves_browser_with,
    };
    use std::path::Path;

    /// Minimal PE header: DOS stub with `e_lfanew`, COFF signature and machine.
    fn write_pe(path: &Path, machine: u16) {
        let mut bytes = vec![0u8; 0x46];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(b"PE\0\0");
        bytes[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn pe_machine_reads_both_windows_architectures() {
        let root = tempfile::tempdir().unwrap();
        let i386 = root.path().join("i386/chrome.exe");
        let amd64 = root.path().join("amd64/chrome.exe");
        write_pe(&i386, PE_MACHINE_I386);
        write_pe(&amd64, PE_MACHINE_AMD64);
        assert_eq!(pe_machine(&i386), Some(PE_MACHINE_I386));
        assert_eq!(pe_machine(&amd64), Some(PE_MACHINE_AMD64));
        assert_eq!(pe_machine(&root.path().join("missing.exe")), None);
    }

    #[test]
    fn modern_windows_rejects_the_win7_browser_only() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root
            .path()
            .join("opt/browser/chromium-1091/chrome-win/chrome.exe");
        let modern = root.path().join("opt/browser/chrome-win64/chrome.exe");
        write_pe(&legacy, PE_MACHINE_I386);
        write_pe(&modern, PE_MACHINE_AMD64);
        assert!(!accepts_bundled_browser(&legacy, Some(false), false));
        assert!(accepts_bundled_browser(&modern, Some(false), false));
        // The Win7 line still ships and launches that same browser.
        assert!(accepts_bundled_browser(&legacy, Some(true), false));
        assert!(!accepts_bundled_browser(&modern, Some(true), false));
    }

    #[test]
    fn large_page_aarch64_rejects_chromium_before_128() {
        let root = tempfile::tempdir().unwrap();
        let old = root
            .path()
            .join("opt/browser/chromium-1091/chrome-linux/chrome");
        let new = root
            .path()
            .join("opt/browser/chromium-1140/chrome-linux/chrome");
        let flat = root.path().join("opt/browser/chrome-linux64/chrome");
        for path in [&old, &new, &flat] {
            touch(path);
        }
        assert!(!accepts_bundled_browser(&old, None, true));
        assert!(accepts_bundled_browser(&new, None, true));
        // A flat legacy layout carries no revision; it keeps the old verdict.
        assert!(accepts_bundled_browser(&flat, None, true));
        // 4 KiB/16 KiB arm64 hosts and x86 keep the previous behaviour.
        assert!(accepts_bundled_browser(&old, None, false));
    }

    #[test]
    fn rejected_registry_browser_falls_through_to_the_next_layout() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join(if cfg!(windows) {
            "opt/browser/chromium-1091/chrome-win/chrome.exe"
        } else {
            "opt/browser/chromium-1091/chrome-linux/chrome"
        });
        let modern = root.path().join(if cfg!(windows) {
            "opt/browser/chrome-win64/chrome.exe"
        } else {
            "opt/browser/chrome-linux64/chrome"
        });
        touch(&legacy);
        touch(&modern);
        let selected = bundled_browser_bin_with(&[root.path().to_path_buf()], &|path| {
            path.is_file() && path != legacy
        });
        assert_eq!(selected, Some(modern));
    }

    #[test]
    fn rejected_registry_entry_does_not_resolve_playwright_revision() {
        let root = tempfile::tempdir().unwrap();
        let browser_root = root.path().join("opt/browser");
        touch(&browser_root.join(if cfg!(windows) {
            "chromium-1091/chrome-win/chrome.exe"
        } else {
            "chromium-1091/chrome-linux/chrome"
        }));
        assert!(!registry_resolves_browser_with(
            &browser_root,
            Some("1091"),
            &|_| false
        ));
        assert!(registry_resolves_browser_with(
            &browser_root,
            Some("1091"),
            &|path| path.is_file()
        ));
        assert!(!registry_resolves_browser_with(
            &browser_root,
            None,
            &|_| false
        ));
    }
}
