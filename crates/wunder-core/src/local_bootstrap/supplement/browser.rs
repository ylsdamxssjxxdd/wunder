//! Bundled browser discovery and offline Playwright registry compatibility.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Whether the running form may drive this bundled browser executable.
///
/// The Windows 7 line ships a 32-bit Chrome 109 under `opt/browser` because it
/// is the last build that runs there. Windows 10/11 local forms run an x64
/// toolchain and use the system Edge/Chrome instead, but a Win7 supplement
/// imported into the same WUNDER_HOME stays behind on upgrade. The PE machine
/// word separates the two without a marker file: the Win7 archive is i386,
/// while modern Chromium archives are x64/arm64.
pub fn bundled_browser_compatible(path: &Path) -> bool {
    accepts_bundled_browser(path, cfg!(all(windows, not(target_vendor = "win7"))))
}

fn accepts_bundled_browser(path: &Path, modern_windows: bool) -> bool {
    !(modern_windows && matches!(pe_machine(path), Some(PE_MACHINE_I386)))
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

const PE_MACHINE_I386: u16 = 0x014c;

/// COFF machine word of a PE image, or `None` when the file is not one.
fn pe_machine(path: &Path) -> Option<u16> {
    // e_lfanew is attacker-controlled in a corrupt file; anything past a
    // plausible header offset is not worth seeking to.
    const MAX_HEADER_OFFSET: u64 = 1 << 20;
    let mut file = std::fs::File::open(path).ok()?;
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos).ok()?;
    if &dos[..2] != b"MZ" {
        return None;
    }
    let offset = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]);
    if u64::from(offset) >= MAX_HEADER_OFFSET {
        return None;
    }
    file.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    let mut coff = [0u8; 6];
    file.read_exact(&mut coff).ok()?;
    if &coff[..4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([coff[4], coff[5]]))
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

#[cfg(test)]
mod tests {
    use super::{
        accepts_bundled_browser, bundled_browser_bin_with, pe_machine,
        registry_resolves_browser_with, PE_MACHINE_I386,
    };
    use std::path::Path;

    const PE_MACHINE_AMD64: u16 = 0x8664;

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
        assert!(!accepts_bundled_browser(&legacy, true));
        assert!(accepts_bundled_browser(&modern, true));
        // The Win7 line still ships and launches that same browser.
        assert!(accepts_bundled_browser(&legacy, false));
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
