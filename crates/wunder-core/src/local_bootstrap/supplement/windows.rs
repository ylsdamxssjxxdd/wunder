//! Windows supplements share a home, not an ABI. Check only managed binaries;
//! explicit overrides and programs installed on the host remain user choices.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub(super) const PE_MACHINE_AMD64: u16 = 0x8664;
pub(super) const PE_MACHINE_I386: u16 = 0x014c;

/// COFF machine word of a PE image, or `None` when the file is not one.
pub(super) fn pe_machine(path: &Path) -> Option<u16> {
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

/// Missing headers do not identify a foreign pack (older custom layouts and
/// non-PE scripts); only a known opposite architecture disqualifies a tool.
pub fn compatible_executable(path: &Path) -> bool {
    !cfg!(windows) || accepts_machine(path, cfg!(target_vendor = "win7"))
}

pub(super) fn accepts_machine(path: &Path, legacy: bool) -> bool {
    !matches!(
        (legacy, pe_machine(path)),
        (true, Some(PE_MACHINE_AMD64)) | (false, Some(PE_MACHINE_I386))
    )
}

// Also gate PATH directories: rejecting python.exe in a probe is not enough
// if the shell can still resolve it (or pip.exe) from the old installation.
pub(super) fn compatible_dir(root: &Path, relative: &str) -> bool {
    if !cfg!(windows) {
        return true;
    }
    let component = relative.split('/').nth(1);
    let binary = match component {
        Some("python") => "opt/python/python.exe",
        Some("node") => "opt/node/node.exe",
        Some("git") => "opt/git/cmd/git.exe",
        Some("bash") => "opt/bash/bin/bash.exe",
        Some("rg") => "opt/rg/rg.exe",
        Some("ffmpeg") => "opt/ffmpeg/bin/ffmpeg.exe",
        Some("7zip") => "opt/7zip/7z.exe",
        Some("powershell") => "opt/powershell/pwsh.exe",
        _ => return true,
    };
    compatible_executable(&root.join(binary))
}

/// The embeddable distribution runs `import site` but ignores PYTHONPATH.
/// Keep the opt-in adapter local to that distribution, including old archives;
/// don't edit Playwright, sitecustomize or a system/user Python installation.
#[cfg(any(windows, test))]
pub(super) fn prepare_playwright(python: &Path) -> anyhow::Result<()> {
    let packages = python.join("Lib/site-packages");
    if !python.join("python.exe").is_file()
        || !packages
            .join("playwright/driver/package/browsers.json")
            .is_file()
        || !std::fs::read_dir(python)?.flatten().any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("python") && name.ends_with("._pth")
        })
    {
        return Ok(());
    }
    for (name, contents) in [
        (
            "_wunder_playwright.py",
            include_str!("_wunder_playwright.py"),
        ),
        ("_wunder_playwright.pth", "import _wunder_playwright\n"),
    ] {
        let file = packages.join(name);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(contents) {
            crate::atomic_write::atomic_write_text(&file, contents)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_existing_embedded_python_without_editing_playwright() {
        let root = tempfile::tempdir().unwrap();
        let python = root.path();
        let packages = python.join("Lib/site-packages");
        let driver = packages.join("playwright/driver/package");
        std::fs::create_dir_all(&driver).unwrap();
        std::fs::write(driver.join("browsers.json"), "{}").unwrap();
        std::fs::write(python.join("python.exe"), "").unwrap();
        prepare_playwright(python).unwrap();
        assert!(!packages.join("_wunder_playwright.pth").exists());
        std::fs::write(python.join("python38._pth"), "import site\n").unwrap();
        prepare_playwright(python).unwrap();
        prepare_playwright(python).unwrap();
        assert_eq!(
            std::fs::read_to_string(packages.join("_wunder_playwright.pth")).unwrap(),
            "import _wunder_playwright\n"
        );
        assert!(packages.join("_wunder_playwright.py").is_file());
        assert_eq!(
            std::fs::read_to_string(driver.join("browsers.json")).unwrap(),
            "{}"
        );
    }
}
