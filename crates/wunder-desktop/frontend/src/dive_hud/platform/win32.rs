//! Win32 layered-window backing for the Dive HUD.
//!
//! A transparent Slint window cannot blend alpha on Win32 (the software
//! renderer presents through GDI), so the overlay uses a native layered window
//! with premultiplied BGRA pixels via `UpdateLayeredWindow`. Fully transparent
//! pixels stay click-through (`WS_EX_TRANSPARENT`).

use super::HudCommand;
use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, RGBQUAD,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, LoadCursorW, PeekMessageW,
    RegisterClassExW, ShowWindow, TranslateMessage, UpdateLayeredWindow, MSG, PM_REMOVE,
    SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const AC_SRC_OVER: u8 = 0;
const AC_SRC_ALPHA: u8 = 1;
const RIPPLE_MS: f32 = 320.0;

static SENDER: OnceLock<Sender<HudCommand>> = OnceLock::new();

pub(super) fn send(command: HudCommand) {
    let sender = SENDER.get_or_init(|| {
        let (tx, rx) = channel();
        thread::spawn(move || run(rx));
        tx
    });
    let _ = sender.send(command);
}

struct Surface {
    dc: isize,
    bitmap: isize,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if self.bitmap != 0 {
                DeleteObject(self.bitmap);
            }
            if self.dc != 0 {
                DeleteDC(self.dc);
            }
        }
    }
}

impl Surface {
    unsafe fn ensure(&mut self, width: i32, height: i32) -> bool {
        if self.dc != 0 && self.width == width && self.height == height {
            return true;
        }
        self.bitmap = 0;
        if self.dc != 0 {
            DeleteDC(self.dc);
            self.dc = 0;
        }
        let screen = GetDC(0);
        if screen == 0 {
            return false;
        }
        let dc = CreateCompatibleDC(screen);
        if dc == 0 {
            ReleaseDC(0, screen);
            return false;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [RGBQUAD {
                rgbRed: 0,
                rgbGreen: 0,
                rgbBlue: 0,
                rgbReserved: 0,
            }],
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, 0, 0);
        ReleaseDC(0, screen);
        if bitmap == 0 || bits.is_null() {
            if bitmap != 0 {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            return false;
        }
        SelectObject(dc, bitmap);
        self.dc = dc;
        self.bitmap = bitmap;
        self.bits = bits as *mut u8;
        self.width = width;
        self.height = height;
        true
    }
}

struct Hud {
    hwnd: HWND,
    visible: bool,
    guide: Option<(i32, i32, i32, i32)>,
    ripple: Option<(i32, i32, Instant)>,
    surface: Surface,
}

impl Default for Hud {
    fn default() -> Self {
        Self {
            hwnd: 0,
            visible: false,
            guide: None,
            ripple: None,
            surface: Surface {
                dc: 0,
                bitmap: 0,
                bits: ptr::null_mut(),
                width: 0,
                height: 0,
            },
        }
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, message, wparam, lparam)
}

fn run(rx: Receiver<HudCommand>) {
    let class: Vec<u16> = "WunderDiveHud\0".encode_utf16().collect();
    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: 0,
            hCursor: LoadCursorW(0, windows_sys::Win32::UI::WindowsAndMessaging::IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: 0,
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            0,
            0,
            instance,
            ptr::null(),
        );
        if hwnd == 0 {
            return;
        }
        let mut hud = Hud::default();
        hud.hwnd = hwnd;
        loop {
            // Pump any messages the layered window receives without blocking
            // the animation loop.
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, 0, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let timeout = if hud.ripple.is_some() {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(250)
            };
            match rx.recv_timeout(timeout) {
                Ok(command) => {
                    apply_command(&mut hud, command);
                    render(&mut hud);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if let Some((_, _, started)) = hud.ripple {
                        if started.elapsed().as_secs_f32() * 1000.0 >= RIPPLE_MS {
                            hud.ripple = None;
                        }
                        render(&mut hud);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        DestroyWindow(hwnd);
    }
}

fn apply_command(hud: &mut Hud, command: HudCommand) {
    match command {
        HudCommand::Show => hud.visible = true,
        HudCommand::Hide => {
            hud.visible = false;
            hud.guide = None;
            hud.ripple = None;
        }
        HudCommand::Clear => {
            hud.guide = None;
            hud.ripple = None;
        }
        HudCommand::Cue(cue) => {
            hud.visible = true;
            hud.guide = Some((cue.x1, cue.y1, cue.x2, cue.y2));
            if cue.ripple {
                let cx = (cue.x1 + cue.x2) / 2;
                let cy = (cue.y1 + cue.y2) / 2;
                hud.ripple = Some((cx, cy, Instant::now()));
            }
        }
    }
}

unsafe fn render(hud: &mut Hud) {
    if !hud.visible || (hud.guide.is_none() && hud.ripple.is_none()) {
        ShowWindow(hud.hwnd, SW_HIDE);
        return;
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    if let Some((x1, y1, x2, y2)) = hud.guide {
        min_x = min_x.min(x1 - 2);
        min_y = min_y.min(y1 - 2);
        max_x = max_x.max(x2 + 2);
        max_y = max_y.max(y2 + 2);
    }
    if let Some((cx, cy, _)) = hud.ripple {
        min_x = min_x.min(cx - 40);
        min_y = min_y.min(cy - 40);
        max_x = max_x.max(cx + 40);
        max_y = max_y.max(cy + 40);
    }
    let width = (max_x - min_x).max(1);
    let height = (max_y - min_y).max(1);
    if !hud.surface.ensure(width, height) {
        return;
    }
    let buffer = std::slice::from_raw_parts_mut(
        hud.surface.bits,
        (width as usize).saturating_mul(height as usize).saturating_mul(4),
    );
    buffer.fill(0);
    if let Some((x1, y1, x2, y2)) = hud.guide {
        draw_guide(
            buffer,
            width,
            height,
            min_x,
            min_y,
            x1,
            y1,
            x2,
            y2,
        );
    }
    if let Some((cx, cy, started)) = hud.ripple {
        let t = (started.elapsed().as_secs_f32() * 1000.0 / RIPPLE_MS).clamp(0.0, 1.0);
        draw_ripple(buffer, width, height, min_x, min_y, cx, cy, t);
    }
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA,
    };
    let destination = POINT { x: min_x, y: min_y };
    let source = POINT { x: 0, y: 0 };
    let size = SIZE {
        cx: width,
        cy: height,
    };
    UpdateLayeredWindow(
        hud.hwnd,
        0,
        &destination,
        &size,
        hud.surface.dc,
        &source,
        0,
        &blend,
        ULW_ALPHA,
    );
    ShowWindow(hud.hwnd, SW_SHOWNOACTIVATE);
}

/// Blend one premultiplied BGRA sample into the top-down buffer.
fn blend(buffer: &mut [u8], width: i32, height: i32, x: i32, y: i32, rgb: [u8; 3], alpha: f32) {
    if x < 0 || y < 0 || x >= width || y >= height || alpha <= 0.0 {
        return;
    }
    let alpha = alpha.clamp(0.0, 1.0);
    let index = ((y * width + x) * 4) as usize;
    let dst_a = f32::from(buffer[index + 3]) / 255.0;
    let out_a = alpha + dst_a * (1.0 - alpha);
    if out_a <= 0.0 {
        return;
    }
    for (channel, source) in rgb.iter().enumerate() {
        let src = f32::from(*source);
        let dst = f32::from(buffer[index + channel]);
        // Existing buffer is premultiplied; blend source straight color.
        let value = (src * alpha + dst * (1.0 - alpha)).clamp(0.0, 255.0);
        buffer[index + channel] = value.round() as u8;
    }
    buffer[index + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

unsafe fn draw_guide(
    buffer: &mut [u8],
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
) {
    let (x1, x2) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
    let (y1, y2) = if y1 <= y2 { (y1, y2) } else { (y2, y1) };
    let color = [248u8, 189u8, 56u8]; // #38BDF8 in BGRA
    let radius = 5.0f32;
    let half_w = (x2 - x1) as f32 * 0.5;
    let half_h = (y2 - y1) as f32 * 0.5;
    let center_x = (x1 + x2) as f32 * 0.5 - offset_x as f32;
    let center_y = (y1 + y2) as f32 * 0.5 - offset_y as f32;
    let local_x1 = (x1 - offset_x).max(0);
    let local_y1 = (y1 - offset_y).max(0);
    let local_x2 = (x2 - offset_x).min(width - 1);
    let local_y2 = (y2 - offset_y).min(height - 1);
    for y in local_y1..=local_y2 {
        for x in local_x1..=local_x2 {
            let dx = (x as f32 - center_x).abs() - half_w + radius;
            let dy = (y as f32 - center_y).abs() - half_h + radius;
            let outside = dx.max(0.0).powi(2) + dy.max(0.0).powi(2);
            let distance = outside.sqrt() + dx.max(dy).min(0.0) - radius;
            if distance <= 0.0 {
                let border = distance > -2.0;
                let alpha = if border { 0.90 } else { 0.12 };
                blend(buffer, width, height, x, y, color, alpha);
            }
        }
    }
}

unsafe fn draw_ripple(
    buffer: &mut [u8],
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    cx: i32,
    cy: i32,
    progress: f32,
) {
    let color = [248u8, 189u8, 56u8];
    let radius = 6.0 + 28.0 * progress;
    let alpha = (1.0 - progress).clamp(0.0, 1.0) * 0.85;
    let center_x = cx - offset_x;
    let center_y = cy - offset_y;
    let reach = (radius + 2.0).ceil() as i32;
    for y in (center_y - reach).max(0)..=(center_y + reach).min(height - 1) {
        for x in (center_x - reach).max(0)..=(center_x + reach).min(width - 1) {
            let dx = (x - center_x) as f32;
            let dy = (y - center_y) as f32;
            let distance = (dx * dx + dy * dy).sqrt() - radius;
            if distance.abs() <= 1.2 {
                let falloff = 1.0 - (distance.abs() / 1.2).clamp(0.0, 1.0);
                blend(buffer, width, height, x, y, color, alpha * falloff);
            }
        }
    }
}
