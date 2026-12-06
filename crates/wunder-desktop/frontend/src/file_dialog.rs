//! Native file and folder pickers for the desktop settings flow. Windows uses
//! the classic common dialog through the already-linked windows-sys bindings,
//! except folder selection, which uses the modern IFileOpenDialog on a
//! dedicated STA thread; other desktop platforms fall back to the dialog
//! helpers that ship with the desktop environment, and return None when none is
//! available.

/// Pick one supplement archive; `None` means the user cancelled or no native
/// picker is available on this platform.
pub fn pick_supplement_archive() -> Option<String> {
    #[cfg(windows)]
    {
        pick_windows()
    }
    #[cfg(not(windows))]
    {
        pick_linux()
    }
}

/// Pick one skill archive for the tools page import; the accepted list matches
/// the web skill upload accept attribute.
pub fn pick_skill_archive() -> Option<String> {
    #[cfg(windows)]
    {
        pick_windows_skill()
    }
    #[cfg(not(windows))]
    {
        pick_linux_skill()
    }
}

/// Pick one companion (dynamic avatar) package; the web dialog accepts zips.
pub fn pick_companion_package() -> Option<String> {
    #[cfg(windows)]
    {
        pick_windows_companion()
    }
    #[cfg(not(windows))]
    {
        pick_linux_companion()
    }
}

/// Pick one local backup archive (the zip written by 数据与恢复); the list on
/// that page covers the archives this machine created, this covers everything
/// else (another machine, a Downloads folder, a USB stick).
pub fn pick_backup_archive() -> Option<String> {
    #[cfg(windows)]
    {
        pick_windows_backup()
    }
    #[cfg(not(windows))]
    {
        pick_linux_backup()
    }
}

/// Pick an executable file (python / git / rg / ffmpeg / browser / shell) for a
/// runtime tool path; `None` means the user cancelled or no native picker is
/// available.
pub fn pick_executable(tool: &str) -> Option<String> {
    let filter_label = match tool {
        "python" => "Python 可执行文件",
        "git" => "Git 可执行文件",
        "rg" => "ripgrep 可执行文件",
        "ffmpeg" => "ffmpeg 可执行文件",
        "browser" => "浏览器可执行文件",
        "node" => "Node 可执行文件",
        "bash" => "Bash 可执行文件",
        "shell" => "shell 可执行文件",
        _ => "可执行文件",
    };
    #[cfg(windows)]
    {
        pick_windows_executable(filter_label)
    }
    #[cfg(not(windows))]
    {
        pick_linux_executable(tool, filter_label)
    }
}

#[cfg(windows)]
fn pick_windows() -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let filter = OsString::from("补充包\0*.zip;*.tar.gz;*.tgz;*.tar\0所有文件\0*.*\0\0")
        .encode_wide()
        .collect::<Vec<u16>>();
    // The buffer doubles as the multi-selection output; one file is enough.
    let mut file_buffer = vec![0u16; 32768];
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = file_buffer.as_mut_ptr();
    dialog.nMaxFile = file_buffer.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    let picked = unsafe { GetOpenFileNameW(&mut dialog) };
    if picked == 0 {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    let path = OsString::from_wide(&file_buffer[..end])
        .to_string_lossy()
        .into_owned();
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(windows)]
fn pick_windows_skill() -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let filter = OsString::from(concat!(
        "技能压缩包\0*.zip;*.skill;*.rar;*.7z;*.tar;*.tgz;*.tar.gz;*.tbz2;*.tar.bz2;*.txz;*.tar.xz\0",
        "所有文件\0*.*\0\0"
    ))
    .encode_wide()
    .collect::<Vec<u16>>();
    let mut file_buffer = vec![0u16; 32768];
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = file_buffer.as_mut_ptr();
    dialog.nMaxFile = file_buffer.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    let picked = unsafe { GetOpenFileNameW(&mut dialog) };
    if picked == 0 {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    let path = OsString::from_wide(&file_buffer[..end])
        .to_string_lossy()
        .into_owned();
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(windows)]
fn pick_windows_companion() -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let filter = OsString::from("形象包\0*.zip\0所有文件\0*.*\0\0")
        .encode_wide()
        .collect::<Vec<u16>>();
    let mut file_buffer = vec![0u16; 32768];
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = file_buffer.as_mut_ptr();
    dialog.nMaxFile = file_buffer.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    let picked = unsafe { GetOpenFileNameW(&mut dialog) };
    if picked == 0 {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    let path = OsString::from_wide(&file_buffer[..end])
        .to_string_lossy()
        .into_owned();
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(windows)]
fn pick_windows_backup() -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let filter = OsString::from("备份文件\0*.zip\0所有文件\0*.*\0\0")
        .encode_wide()
        .collect::<Vec<u16>>();
    let mut file_buffer = vec![0u16; 32768];
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = file_buffer.as_mut_ptr();
    dialog.nMaxFile = file_buffer.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    let picked = unsafe { GetOpenFileNameW(&mut dialog) };
    if picked == 0 {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    let path = OsString::from_wide(&file_buffer[..end])
        .to_string_lossy()
        .into_owned();
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(windows)]
fn pick_windows_executable(filter_label: &str) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let executables = OsString::from("可执行文件\0*.exe;*.bat;*.cmd\0所有文件\0*.*\0\0")
        .encode_wide()
        .collect::<Vec<u16>>();
    let label = OsString::from(filter_label)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    // The buffer doubles as the multi-selection output; one file is enough.
    let mut file_buffer = vec![0u16; 32768];
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFilter = executables.as_ptr();
    dialog.lpstrFile = file_buffer.as_mut_ptr();
    dialog.nMaxFile = file_buffer.len() as u32;
    dialog.lpstrTitle = label.as_ptr();
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    let picked = unsafe { GetOpenFileNameW(&mut dialog) };
    if picked == 0 {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    let path = OsString::from_wide(&file_buffer[..end])
        .to_string_lossy()
        .into_owned();
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(not(windows))]
fn pick_linux() -> Option<String> {
    for (program, args) in [
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                "--file-filter=补充包 | *.zip *.tar.gz *.tgz *.tar".to_string(),
            ],
        ),
        (
            "kdialog",
            vec!["--getopenfilename".to_string(), ". *.zip".to_string()],
        ),
    ] {
        if let Ok(output) = std::process::Command::new(program).args(&args).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn pick_linux_skill() -> Option<String> {
    for (program, args) in [
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                "--file-filter=技能压缩包 | *.zip *.skill *.rar *.7z *.tar *.tgz *.tar.gz *.tbz2 *.tar.bz2 *.txz *.tar.xz".to_string(),
            ],
        ),
        (
            "kdialog",
            vec![
                "--getopenfilename".to_string(),
                ". *.zip *.skill *.rar *.7z *.tar *.tgz *.tar.gz *.tbz2 *.tar.bz2 *.txz *.tar.xz".to_string(),
            ],
        ),
    ] {
        if let Ok(output) = std::process::Command::new(program).args(&args).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn pick_linux_companion() -> Option<String> {
    for (program, args) in [
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                "--file-filter=形象包 | *.zip".to_string(),
            ],
        ),
        (
            "kdialog",
            vec!["--getopenfilename".to_string(), ". *.zip".to_string()],
        ),
    ] {
        if let Ok(output) = std::process::Command::new(program).args(&args).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn pick_linux_backup() -> Option<String> {
    for (program, args) in [
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                "--file-filter=备份文件 | *.zip".to_string(),
            ],
        ),
        (
            "kdialog",
            vec!["--getopenfilename".to_string(), ". *.zip".to_string()],
        ),
    ] {
        if let Ok(output) = std::process::Command::new(program).args(&args).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn pick_linux_executable(tool: &str, filter_label: &str) -> Option<String> {
    for (program, args) in [
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                format!("--file-filter={filter_label} | *.{tool}"),
            ],
        ),
        (
            "kdialog",
            vec!["--getopenfilename".to_string(), format!(". *.{tool}")],
        ),
    ] {
        if let Ok(output) = std::process::Command::new(program).args(&args).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// §8.2 attachment picker: multi-select files for the composer. Returns the
/// selected absolute paths; an empty vector means the dialog was cancelled.
pub fn pick_attachments() -> Result<Vec<String>, String> {
    #[cfg(windows)]
    {
        Ok(pick_windows_attachments())
    }
    #[cfg(not(windows))]
    {
        Ok(pick_linux_attachments())
    }
}

/// Reads one picked file into the composer's attachment shape: a `data:` URL
/// plus the detected content type. Files above the cap are skipped by the
/// caller so one huge pick cannot balloon the message.
pub fn read_attachment(path: &str) -> Option<crate::image_attachment::AttachmentDraft> {
    use base64::Engine;
    const MAX_ATTACHMENT_BYTES: u64 = 8 * 1024 * 1024;
    let path_buf = std::path::PathBuf::from(path);
    let name = path_buf
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let metadata = std::fs::metadata(&path_buf).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_ATTACHMENT_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path_buf).ok()?;
    let mime = attachment_mime(&path_buf);
    let preview = crate::image_attachment::thumbnail_from_bytes(mime, &bytes);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(crate::image_attachment::AttachmentDraft {
        name,
        mime_type: mime.into(),
        data_url: format!("data:{mime};base64,{encoded}"),
        preview,
    })
}

/// Content type from the extension. The runtime forwards this verbatim, so a
/// wrong guess would surface as a provider error; unknown types fall back to
/// `application/octet-stream` rather than pretending to be text.
fn attachment_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("txt") | Some("log") | Some("md") | Some("csv") => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(windows)]
fn pick_windows_attachments() -> Vec<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    // An Explorer-style multi-select returns "directory\0name1\0name2\0\0";
    // a single selection returns the full path in one field.
    let filter = OsString::from(
        "图片\0*.png;*.jpg;*.jpeg;*.gif;*.webp;*.bmp\0文本\0*.txt;*.log;*.md;*.json;*.csv\0所有文件\0*.*\0\0",
    )
    .encode_wide()
    .collect::<Vec<u16>>();
    let mut file_buffer = vec![0u16; 65536];
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = file_buffer.as_mut_ptr();
    dialog.nMaxFile = file_buffer.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST
        | OFN_PATHMUSTEXIST
        | OFN_HIDEREADONLY
        | OFN_NOCHANGEDIR
        | OFN_ALLOWMULTISELECT
        | OFN_EXPLORER;
    let picked = unsafe { GetOpenFileNameW(&mut dialog) };
    if picked == 0 {
        return Vec::new();
    }
    // The buffer holds NUL-separated segments ending in a double NUL; the first
    // segment is the directory when more than one follows.
    let mut segments: Vec<String> = Vec::new();
    let mut start = 0usize;
    for (index, unit) in file_buffer.iter().enumerate() {
        if *unit != 0 {
            continue;
        }
        if index == start {
            break;
        }
        segments.push(
            OsString::from_wide(&file_buffer[start..index])
                .to_string_lossy()
                .into_owned(),
        );
        start = index + 1;
    }
    match segments.len() {
        0 => Vec::new(),
        1 => vec![segments.remove(0)],
        _ => {
            let directory = segments.remove(0);
            segments
                .into_iter()
                .map(|name| {
                    std::path::Path::new(&directory)
                        .join(name)
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
        }
    }
}

#[cfg(not(windows))]
fn pick_linux_attachments() -> Vec<String> {
    // zenity is the only picker available without extra crates; a missing
    // binary simply yields no selection.
    let output = std::process::Command::new("zenity")
        .args(["--file-selection", "--multiple", "--separator=\n"])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Pick an existing directory for workspace binding or export. The native
/// chooser pumps a modal message loop, so it never runs on the caller's thread:
/// entering it from a Slint callback freezes the workbench and leaves the
/// dialog without a responsive parent (the reported "export hangs, no folder
/// window" failure on Windows). It owns `window`, runs on a dedicated STA
/// thread, and reports the selection back on the Slint event loop.
/// `None` means the user cancelled or no native picker is available.
pub fn pick_directory_async(
    window: &slint::Window,
    title: &str,
    on_done: impl FnOnce(Option<String>) + Send + 'static,
) {
    let title = title.to_owned();
    let owner = window_owner(window);
    std::thread::spawn(move || {
        let picked = pick_directory_blocking(&title, owner);
        let _ = slint::invoke_from_event_loop(move || on_done(picked));
    });
}

/// Native top-level handle used as the dialog owner; 0 means "no owner", which
/// is also what every non-Windows backend gets (the helper window there has no
/// cross-process owner notion).
#[cfg(windows)]
fn window_owner(window: &slint::Window) -> isize {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match window.window_handle().window_handle() {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(win32) => win32.hwnd.get(),
            _ => 0,
        },
        Err(_) => 0,
    }
}

#[cfg(not(windows))]
fn window_owner(_window: &slint::Window) -> isize {
    0
}

fn pick_directory_blocking(title: &str, owner: isize) -> Option<String> {
    #[cfg(windows)]
    {
        pick_windows_directory(title, owner)
    }
    #[cfg(not(windows))]
    {
        let _ = owner;
        pick_linux_directory(title)
    }
}

#[cfg(windows)]
fn pick_windows_directory(title: &str, owner: isize) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST,
        FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    // The shell folder picker is an STA COM client. A worker thread starts with
    // no apartment, and the legacy BIF_NEWDIALOGSTYLE picker silently refuses to
    // display on such a thread, which is exactly the "clicked export, no
    // directory window" symptom. Claim the STA for as long as the dialog lives;
    // CoInitializeEx's S_FALSE (already initialized) still needs CoUninitialize.
    if let Err(error) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) } {
        // 没有 STA 时 shell 选择器不会显示，只能静默取消；这条是排查
        // 「点了导出没有窗口」时唯一的外部线索。
        eprintln!("[file-dialog] 目录选择器 COM STA 初始化失败: {error}");
        return None;
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _apartment = Apartment;

    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let dialog: IFileOpenDialog =
        match unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) } {
            Ok(dialog) => dialog,
            Err(error) => {
                eprintln!("[file-dialog] 目录选择器创建失败: {error}");
                return None;
            }
        };
    unsafe {
        dialog
            .SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR)
            .ok()?;
        dialog.SetTitle(PCWSTR(title.as_ptr())).ok()?;
        // Cancelling is the caller's normal "keep current value" path; every
        // other failure means the dialog could not be shown at all.
        if let Err(error) = dialog.Show(HWND(owner)) {
            const ERROR_CANCELLED: i32 = 0x8007_04C7u32 as i32;
            if error.code().0 != ERROR_CANCELLED {
                eprintln!("[file-dialog] 目录选择器无法显示（owner={owner}）: {error}");
            }
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let picked = name.to_string().ok();
        CoTaskMemFree(Some(name.0.cast()));
        let picked = picked?;
        (!picked.trim().is_empty()).then_some(picked)
    }
}

#[cfg(not(windows))]
fn pick_linux_directory(title: &str) -> Option<String> {
    for (program, args) in [
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                "--directory".to_string(),
                format!("--title={}", title),
            ],
        ),
        (
            "kdialog",
            vec![
                "--getexistingdirectory".to_string(),
                ".".to_string(),
                format!("--title={}", title),
            ],
        ),
    ] {
        if let Ok(output) = std::process::Command::new(program).args(&args).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
    }
    None
}
