//! System-wide global hotkey for the Dive input bar.
//!
//! Windows uses `RegisterHotKey` on a dedicated message-loop thread; Linux
//! uses X11 `XGrabKey` on the root window (Wayland has no global grab). The
//! pressed handler runs on the platform thread, so callers must hop back to
//! the Slint event loop (the Dive controller does this via `Weak` upgrade).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// Parse a hotkey such as `Ctrl+Shift+Space`.
///
/// At least one modifier is required so a bare letter or Space can never be
/// stolen from every application on the desktop. Returns the normalized
/// spelling so the settings page can store the canonical form.
#[allow(dead_code)]
pub fn normalize(raw: &str) -> Result<String, String> {
    let parsed = parse(raw)?;
    Ok(parsed.display)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub key: KeyCode,
    pub display: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCode {
    Char(u8),
    Space,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Function(u8),
    Left,
    Right,
    Up,
    Down,
}

fn parse(raw: &str) -> Result<Hotkey, String> {
    parse_with(raw, true)
}

fn parse_with(raw: &str, require_modifier: bool) -> Result<Hotkey, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hotkey is empty".to_string());
    }
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut meta = false;
    let mut key: Option<KeyCode> = None;
    let mut display_key = String::new();
    for token in trimmed.split('+').map(str::trim) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => {
                ctrl = true;
                continue;
            }
            "shift" => {
                shift = true;
                continue;
            }
            "alt" | "option" => {
                alt = true;
                continue;
            }
            "meta" | "win" | "super" | "cmd" | "command" => {
                meta = true;
                continue;
            }
            _ => {}
        }
        if key.is_some() {
            return Err("hotkey has more than one non-modifier key".to_string());
        }
        let parsed = match lower.as_str() {
            "space" => (KeyCode::Space, "Space".to_string()),
            "enter" | "return" => (KeyCode::Enter, "Enter".to_string()),
            "esc" | "escape" => (KeyCode::Escape, "Esc".to_string()),
            "tab" => (KeyCode::Tab, "Tab".to_string()),
            "backspace" => (KeyCode::Backspace, "Backspace".to_string()),
            "delete" | "del" => (KeyCode::Delete, "Delete".to_string()),
            "left" => (KeyCode::Left, "Left".to_string()),
            "right" => (KeyCode::Right, "Right".to_string()),
            "up" => (KeyCode::Up, "Up".to_string()),
            "down" => (KeyCode::Down, "Down".to_string()),
            other if other.len() == 1 && other.as_bytes()[0].is_ascii_alphanumeric() => {
                let ch = other.as_bytes()[0].to_ascii_uppercase();
                (KeyCode::Char(ch), (ch as char).to_string())
            }
            other if other.starts_with('f') && other.len() <= 3 => {
                let number: u8 = other[1..]
                    .parse()
                    .map_err(|_| format!("unknown hotkey key: {token}"))?;
                if !(1..=12).contains(&number) {
                    return Err(format!("unknown hotkey key: {token}"));
                }
                (KeyCode::Function(number), format!("F{number}"))
            }
            _ => return Err(format!("unknown hotkey key: {token}")),
        };
        key = Some(parsed.0);
        display_key = parsed.1;
    }
    let key = key.ok_or_else(|| "hotkey has no key".to_string())?;
    if require_modifier && !(ctrl || shift || alt || meta) {
        return Err("hotkey needs at least one modifier (Ctrl/Shift/Alt/Meta)".to_string());
    }
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl".to_string());
    }
    if shift {
        parts.push("Shift".to_string());
    }
    if alt {
        parts.push("Alt".to_string());
    }
    if meta {
        parts.push("Meta".to_string());
    }
    parts.push(display_key);
    Ok(Hotkey {
        ctrl,
        shift,
        alt,
        meta,
        key,
        display: parts.join("+"),
    })
}

/// One grabbed hotkey. Dropping it stops the listener thread and releases the
/// grab on a best-effort basis.
pub struct HotkeyHandle {
    stop: Arc<AtomicBool>,
    ready: Option<Receiver<Result<(), String>>>,
}

impl HotkeyHandle {
    pub fn poll_ready(&mut self) -> Option<Result<(), String>> {
        let receiver = self.ready.as_ref()?;
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("hotkey thread exited before registering".to_string())
            }
        };
        self.ready = None;
        Some(result)
    }
}

impl Drop for HotkeyHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub fn register(
    raw: &str,
    handler: impl Fn() + Send + Sync + 'static,
) -> Result<HotkeyHandle, String> {
    let parsed = parse(raw)?;
    spawn_registered(parsed, handler)
}

/// 注册允许不带修饰键的系统级快捷键（如单独 F3 的手动语音识别）。
/// 只供应用内固定功能使用；用户可配置的唤出热键仍走 `register`。
pub fn register_unmodified(
    raw: &str,
    handler: impl Fn() + Send + Sync + 'static,
) -> Result<HotkeyHandle, String> {
    let parsed = parse_with(raw, false)?;
    spawn_registered(parsed, handler)
}

fn spawn_registered(
    parsed: Hotkey,
    handler: impl Fn() + Send + Sync + 'static,
) -> Result<HotkeyHandle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let handler: Arc<dyn Fn() + Send + Sync> = Arc::new(handler);
    let ready = platform::spawn(parsed, stop.clone(), handler)?;
    Ok(HotkeyHandle {
        stop,
        ready: Some(ready),
    })
}

#[cfg(windows)]
mod platform {
    use super::{Hotkey, KeyCode};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    pub fn spawn(
        hotkey: Hotkey,
        stop: Arc<AtomicBool>,
        handler: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<std::sync::mpsc::Receiver<Result<(), String>>, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("wunder-hotkey".into())
            .spawn(move || {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
                    MOD_SHIFT, MOD_WIN,
                };
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY,
                };
                let mut modifiers = MOD_NOREPEAT;
                if hotkey.ctrl {
                    modifiers |= MOD_CONTROL;
                }
                if hotkey.shift {
                    modifiers |= MOD_SHIFT;
                }
                if hotkey.alt {
                    modifiers |= MOD_ALT;
                }
                if hotkey.meta {
                    modifiers |= MOD_WIN;
                }
                let vk = key_to_vk(hotkey.key);
                const ID: i32 = 0x534B;
                let ok = unsafe { RegisterHotKey(0, ID, modifiers, vk) };
                if ok == 0 {
                    let _ =
                        ready_tx.send(Err("RegisterHotKey failed (hotkey may be in use)".into()));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                loop {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let mut message: MSG = unsafe { std::mem::zeroed() };
                    let has = unsafe { PeekMessageW(&mut message, 0, 0, 0, PM_REMOVE) };
                    if has != 0 {
                        if message.message == WM_HOTKEY && message.wParam == ID as usize {
                            handler();
                        }
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                unsafe { UnregisterHotKey(0, ID) };
            })
            .map_err(|error| error.to_string())?;
        Ok(ready_rx)
    }

    fn key_to_vk(key: KeyCode) -> u32 {
        match key {
            KeyCode::Char(ch) => u32::from(ch),
            KeyCode::Space => 0x20,
            KeyCode::Enter => 0x0D,
            KeyCode::Escape => 0x1B,
            KeyCode::Tab => 0x09,
            KeyCode::Backspace => 0x08,
            KeyCode::Delete => 0x2E,
            KeyCode::Function(number) => 0x70 + u32::from(number - 1),
            KeyCode::Left => 0x25,
            KeyCode::Up => 0x26,
            KeyCode::Right => 0x27,
            KeyCode::Down => 0x28,
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{Hotkey, KeyCode};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    pub fn spawn(
        hotkey: Hotkey,
        stop: Arc<AtomicBool>,
        handler: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<std::sync::mpsc::Receiver<Result<(), String>>, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("wunder-hotkey".into())
            .spawn(move || {
                let xlib = match x11_dl::xlib::Xlib::open() {
                    Ok(xlib) => xlib,
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!("X11 unavailable: {error}")));
                        return;
                    }
                };
                unsafe {
                    let display = (xlib.XOpenDisplay)(std::ptr::null());
                    if display.is_null() {
                        let _ = ready_tx.send(Err("cannot open X11 display".to_string()));
                        return;
                    }
                    let screen = (xlib.XDefaultScreen)(display);
                    let root = (xlib.XRootWindow)(display, screen);
                    let keysym = key_to_keysym(hotkey.key);
                    let keycode = (xlib.XKeysymToKeycode)(display, keysym);
                    if keycode == 0 {
                        (xlib.XCloseDisplay)(display);
                        let _ = ready_tx.send(Err("X11 has no keycode for that hotkey".into()));
                        return;
                    }
                    let mut base = 0u32;
                    if hotkey.shift {
                        base |= x11_dl::xlib::ShiftMask;
                    }
                    if hotkey.ctrl {
                        base |= x11_dl::xlib::ControlMask;
                    }
                    if hotkey.alt {
                        base |= x11_dl::xlib::Mod1Mask;
                    }
                    if hotkey.meta {
                        base |= x11_dl::xlib::Mod4Mask;
                    }
                    // NumLock and CapsLock change the state bits of the same
                    // chord, so grab every combination and filter below.
                    let lock = x11_dl::xlib::LockMask;
                    let mod2 = x11_dl::xlib::Mod2Mask;
                    let ignore = lock | mod2;
                    for extra in [0u32, lock, mod2, lock | mod2] {
                        (xlib.XGrabKey)(
                            display,
                            keycode as i32,
                            base | extra,
                            root,
                            1,
                            x11_dl::xlib::GrabModeAsync,
                            x11_dl::xlib::GrabModeAsync,
                        );
                    }
                    (xlib.XSync)(display, 0);
                    let _ = ready_tx.send(Ok(()));
                    while !stop.load(Ordering::Acquire) {
                        while (xlib.XPending)(display) > 0 {
                            let mut event: x11_dl::xlib::XEvent = std::mem::zeroed();
                            (xlib.XNextEvent)(display, &mut event);
                            let key = event.key;
                            if key.type_ == x11_dl::xlib::KeyPress
                                && key.keycode == keycode as u32
                                && (key.state & !ignore) == base
                            {
                                handler();
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    for extra in [0u32, lock, mod2, lock | mod2] {
                        (xlib.XUngrabKey)(display, keycode as i32, base | extra, root);
                    }
                    (xlib.XSync)(display, 0);
                    (xlib.XCloseDisplay)(display);
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(ready_rx)
    }

    fn key_to_keysym(key: KeyCode) -> u64 {
        use x11_dl::keysym;
        match key {
            KeyCode::Char(ch) => u64::from(ch),
            KeyCode::Space => u64::from(keysym::XK_space),
            KeyCode::Enter => u64::from(keysym::XK_Return),
            KeyCode::Escape => u64::from(keysym::XK_Escape),
            KeyCode::Tab => u64::from(keysym::XK_Tab),
            KeyCode::Backspace => u64::from(keysym::XK_BackSpace),
            KeyCode::Delete => u64::from(keysym::XK_Delete),
            KeyCode::Function(number) => u64::from(keysym::XK_F1) + u64::from(number - 1),
            KeyCode::Left => u64::from(keysym::XK_Left),
            KeyCode::Right => u64::from(keysym::XK_Right),
            KeyCode::Up => u64::from(keysym::XK_Up),
            KeyCode::Down => u64::from(keysym::XK_Down),
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::Hotkey;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    pub fn spawn(
        _hotkey: Hotkey,
        _stop: Arc<AtomicBool>,
        _handler: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<std::sync::mpsc::Receiver<Result<(), String>>, String> {
        Err("global hotkeys are not supported on this platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{normalize, parse, parse_with, HotkeyHandle, KeyCode};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn normalizes_common_spellings() {
        assert_eq!(normalize("ctrl+shift+space").unwrap(), "Ctrl+Shift+Space");
        assert_eq!(normalize("ALT + F5").unwrap(), "Alt+F5");
        assert_eq!(normalize("win+enter").unwrap(), "Meta+Enter");
    }

    #[test]
    fn rejects_bare_keys_and_unknown_names() {
        assert!(parse("space").is_err());
        assert!(parse("Ctrl+Shift").is_err());
        assert!(parse("Ctrl+Banana").is_err());
        assert!(parse("Ctrl+A+B").is_err());
    }

    #[test]
    fn parses_function_and_letters() {
        let hotkey = parse("Ctrl+F12").unwrap();
        assert_eq!(hotkey.key, KeyCode::Function(12));
        assert!(hotkey.ctrl && !hotkey.shift);
        assert_eq!(parse("Shift+7").unwrap().key, KeyCode::Char(b'7'));
    }

    #[test]
    fn unmodified_function_key_is_available_for_manual_voice() {
        let f3 = parse_with("f3", false).unwrap();
        assert_eq!(f3.key, KeyCode::Function(3));
        assert!(!f3.ctrl && !f3.shift && !f3.alt && !f3.meta);
        assert_eq!(f3.display, "F3");
        // 用户可配置的唤出热键仍必须带修饰键。
        assert!(parse("F3").is_err());
    }

    #[test]
    fn registration_result_is_polled_without_waiting() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut handle = HotkeyHandle {
            stop: Arc::new(AtomicBool::new(false)),
            ready: Some(rx),
        };
        assert!(handle.poll_ready().is_none());
        tx.send(Ok(())).unwrap();
        assert_eq!(handle.poll_ready(), Some(Ok(())));
        assert!(handle.poll_ready().is_none());
    }

    #[test]
    fn disconnected_registration_reports_an_error() {
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        drop(tx);
        let mut handle = HotkeyHandle {
            stop: Arc::new(AtomicBool::new(false)),
            ready: Some(rx),
        };
        assert!(handle.poll_ready().is_some_and(|result| result.is_err()));
    }
}
