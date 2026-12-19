//! Per-user login autostart registration for the desktop app.
//!
//! The preference lives in `desktop.settings.json` (off by default); toggling
//! it writes or removes the native login entry:
//! - Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//! - Linux: `$XDG_CONFIG_HOME/autostart/wunder.desktop`
//! - macOS: `~/Library/LaunchAgents/dev.wunder.desktop.autostart.plist`
//!
//! Every entry launches the current executable with [`AUTOSTART_ARG`] so the
//! shell can start hidden in the tray instead of popping the main window.

use anyhow::{Context, Result};
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::path::Path;
use std::path::PathBuf;

/// Command-line flag used by the login entry and recognised by the shell.
pub const AUTOSTART_ARG: &str = "--autostart";

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "wunder-desktop";

#[cfg(target_os = "linux")]
const LINUX_ENTRY_NAME: &str = "wunder.desktop";
#[cfg(target_os = "macos")]
const MACOS_LAUNCH_AGENT: &str = "dev.wunder.desktop.autostart.plist";

/// Executable path that should be registered for login startup. Linux
/// AppImage runs mount under a temporary directory, so prefer `$APPIMAGE`.
pub fn launch_executable() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(appimage) = std::env::var_os("APPIMAGE") {
        let path = PathBuf::from(appimage);
        if path.is_absolute() && path.is_file() {
            return Ok(path);
        }
    }
    std::env::current_exe().context("无法定位当前程序路径")
}

/// Register or remove the login entry for the current executable.
pub fn set_enabled(enabled: bool) -> Result<()> {
    #[cfg(windows)]
    {
        windows_registry::set_enabled(enabled)
    }
    #[cfg(target_os = "linux")]
    {
        linux_autostart::set_enabled(enabled)
    }
    #[cfg(target_os = "macos")]
    {
        macos_autostart::set_enabled(enabled)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("当前平台不支持开机自启")
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_file_atomic(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("无法创建开机自启目录：{}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("autostart");
    let temp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    std::fs::write(&temp, content)
        .with_context(|| format!("无法写入开机自启文件：{}", temp.display()))?;
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error).with_context(|| format!("无法替换开机自启文件：{}", path.display()));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove_file_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("无法删除开机自启文件：{}", path.display())),
    }
}

/// Quote one `Exec` argument for a freedesktop desktop entry.
#[cfg(any(target_os = "linux", test))]
fn desktop_exec_quote(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut escaped = String::with_capacity(raw.len() + 2);
    escaped.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            '%' => escaped.push_str("%%"),
            _ => escaped.push(ch),
        }
    }
    escaped.push('"');
    escaped
}

/// Desktop entry used by XDG autostart sessions.
#[cfg(any(target_os = "linux", test))]
fn linux_desktop_entry(executable: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=wunder 桌面版\nComment=Start wunder Desktop on login\nExec={} {}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        desktop_exec_quote(executable),
        AUTOSTART_ARG
    )
}

#[cfg(any(target_os = "macos", test))]
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// LaunchAgent plist used by macOS login sessions.
#[cfg(any(target_os = "macos", test))]
fn macos_launch_agent(executable: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.wunder.desktop.autostart</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>{AUTOSTART_ARG}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
</dict>
</plist>
"#,
        xml_escape(&executable.to_string_lossy())
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn os_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("无法确定用户主目录"))
}

#[cfg(target_os = "linux")]
mod linux_autostart {
    use super::*;

    fn config_home() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
            let path = PathBuf::from(path);
            if path.is_absolute() && !path.as_os_str().is_empty() {
                return Ok(path);
            }
        }
        Ok(os_home()?.join(".config"))
    }

    fn autostart_path_in(config_home: &Path) -> PathBuf {
        config_home.join("autostart").join(LINUX_ENTRY_NAME)
    }

    pub(super) fn set_enabled(enabled: bool) -> Result<()> {
        let path = autostart_path_in(&config_home()?);
        if enabled {
            let executable = launch_executable()?;
            write_file_atomic(&path, &linux_desktop_entry(&executable))
        } else {
            remove_file_if_exists(&path)
        }
    }

    #[cfg(test)]
    pub(super) fn test_autostart_path(root: &Path) -> PathBuf {
        autostart_path_in(root)
    }
}

#[cfg(target_os = "macos")]
mod macos_autostart {
    use super::*;

    fn autostart_path_in(home: &Path) -> PathBuf {
        home.join("Library")
            .join("LaunchAgents")
            .join(MACOS_LAUNCH_AGENT)
    }

    pub(super) fn set_enabled(enabled: bool) -> Result<()> {
        let path = autostart_path_in(&os_home()?);
        if enabled {
            let executable = launch_executable()?;
            write_file_atomic(&path, &macos_launch_agent(&executable))
        } else {
            remove_file_if_exists(&path)
        }
    }
}

#[cfg(windows)]
mod windows_registry {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn registry_error(action: &str, status: WIN32_ERROR) -> anyhow::Error {
        anyhow::anyhow!(
            "{action}失败：{}",
            std::io::Error::from_raw_os_error(status as i32)
        )
    }

    pub(super) fn set_enabled(enabled: bool) -> Result<()> {
        let key_path = wide(RUN_KEY);
        let value_name = wide(RUN_VALUE);
        if enabled {
            let executable = launch_executable()?;
            let command = format!("\"{}\" {AUTOSTART_ARG}", executable.display());
            let data = wide(&command);
            let mut key: HKEY = 0;
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    key_path.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut key,
                    std::ptr::null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                return Err(registry_error("写入开机自启注册表", status));
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    data.as_ptr().cast::<u8>(),
                    data.len() * std::mem::size_of::<u16>(),
                )
            };
            let status = unsafe {
                RegSetValueExW(
                    key,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            };
            unsafe {
                let _ = RegCloseKey(key);
            }
            if status != ERROR_SUCCESS {
                return Err(registry_error("写入开机自启注册表值", status));
            }
            return Ok(());
        }

        let mut key: HKEY = 0;
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key_path.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            return Err(registry_error("打开开机自启注册表", status));
        }
        let status = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
        unsafe {
            let _ = RegCloseKey(key);
        }
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
            return Err(registry_error("删除开机自启注册表值", status));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_uses_autostart_flag_and_quotes_special_paths() {
        let entry = linux_desktop_entry(Path::new("/opt/wunder app/bin/wunder $desktop"));
        assert!(entry.contains("Type=Application"));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
        assert!(
            entry.contains("Exec=\"/opt/wunder app/bin/wunder \\$desktop\" --autostart"),
            "{entry}"
        );
    }

    #[test]
    fn macos_plist_uses_autostart_flag_and_escapes_xml() {
        let plist = macos_launch_agent(Path::new("/Applications/Wunder & Co/wunder"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<string>/Applications/Wunder &amp; Co/wunder</string>"));
        assert!(plist.contains("<string>--autostart</string>"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_autostart_file_round_trips_in_temp_home() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = linux_autostart::test_autostart_path(directory.path());
        let executable = Path::new("/opt/wunder/wunder-desktop");
        write_file_atomic(&path, &linux_desktop_entry(executable)).expect("enable");
        let content = std::fs::read_to_string(&path).expect("read entry");
        assert!(content.contains("--autostart"));
        assert!(content.contains("/opt/wunder/wunder-desktop"));
        remove_file_if_exists(&path).expect("disable");
        assert!(!path.exists());
        remove_file_if_exists(&path).expect("disable is idempotent");
    }
}
