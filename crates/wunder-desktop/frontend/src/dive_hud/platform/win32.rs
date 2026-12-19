//! Win32 layered-window backing for the Dive HUD.
//!
//! A transparent Slint window cannot blend alpha on Win32 (the software
//! renderer presents through GDI), so the overlay uses a native layered window
//! with premultiplied BGRA pixels via `UpdateLayeredWindow`. Fully transparent
//! pixels stay click-through (`WS_EX_TRANSPARENT`).
//!
//! Besides the single action guide and click ripple, the HUD draws temporary
//! annotations requested by the model (`kind=annotate`): rounded rectangles,
//! ellipses, arrows and short text labels.

use super::HudCommand;
use crate::dive_hud::{HudMark, MarkKind};
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, FF_SWISS, FW_SEMIBOLD, GetDC, GetTextExtentPoint32W,
    OUT_DEFAULT_PRECIS, RGBQUAD, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    TextOutW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, LoadCursorW, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage,
    ULW_ALPHA, UpdateLayeredWindow, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const AC_SRC_OVER: u8 = 0;
const AC_SRC_ALPHA: u8 = 1;
const RIPPLE_MS: f32 = 320.0;
const LABEL_HEIGHT: i32 = 24;
const LABEL_FONT_HEIGHT: i32 = 15;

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
            // Release the memory DC before its selected bitmap so the bitmap
            // is no longer owned by the DC when deleted.
            if self.dc != 0 {
                DeleteDC(self.dc);
            }
            if self.bitmap != 0 {
                DeleteObject(self.bitmap);
            }
        }
    }
}

impl Surface {
    unsafe fn ensure(&mut self, width: i32, height: i32) -> bool {
        if self.dc != 0 && self.width == width && self.height == height {
            return true;
        }
        if self.dc != 0 {
            DeleteDC(self.dc);
            self.dc = 0;
        }
        if self.bitmap != 0 {
            DeleteObject(self.bitmap);
            self.bitmap = 0;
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
    marks: Vec<HudMark>,
    marks_started: Option<Instant>,
    marks_ttl: Duration,
    surface: Surface,
}

impl Default for Hud {
    fn default() -> Self {
        Self {
            hwnd: 0,
            visible: false,
            guide: None,
            ripple: None,
            marks: Vec::new(),
            marks_started: None,
            marks_ttl: Duration::from_millis(20_000),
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

impl Hud {
    fn expire_marks(&mut self) -> bool {
        if self.marks.is_empty() {
            self.marks_started = None;
            return false;
        }
        if let Some(started) = self.marks_started {
            if started.elapsed() >= self.marks_ttl {
                self.marks.clear();
                self.marks_started = None;
                return true;
            }
        }
        false
    }

    fn marks_remaining(&self) -> Option<Duration> {
        if self.marks.is_empty() {
            return None;
        }
        self.marks_started
            .map(|started| self.marks_ttl.saturating_sub(started.elapsed()))
    }

    fn has_content(&self) -> bool {
        self.guide.is_some() || self.ripple.is_some() || !self.marks.is_empty()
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
            // 无动画、无待到期标注时阻塞等待命令，避免空闲时每 250ms 空转；
            // 波纹动画按 16ms 刷新，标注到期前按剩余时间（最多 250ms）唤醒。
            let animated = hud.ripple.is_some();
            let marks_wait = hud.marks_remaining();
            if !animated && marks_wait.is_none() {
                match rx.recv() {
                    Ok(command) => {
                        apply_command(&mut hud, command);
                        render(&mut hud);
                    }
                    Err(_) => break,
                }
                continue;
            }
            let timeout = if animated {
                Duration::from_millis(16)
            } else {
                marks_wait
                    .unwrap_or(Duration::from_millis(250))
                    .min(Duration::from_millis(250))
            };
            match rx.recv_timeout(timeout) {
                Ok(command) => {
                    apply_command(&mut hud, command);
                    render(&mut hud);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    let mut dirty = false;
                    if let Some((_, _, started)) = hud.ripple {
                        if started.elapsed().as_secs_f32() * 1000.0 >= RIPPLE_MS {
                            hud.ripple = None;
                        }
                        dirty = true;
                    }
                    if hud.expire_marks() {
                        dirty = true;
                    }
                    if dirty {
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
            hud.marks.clear();
            hud.marks_started = None;
        }
        HudCommand::Clear => {
            hud.guide = None;
            hud.ripple = None;
            hud.marks.clear();
            hud.marks_started = None;
        }
        HudCommand::ClearCue => {
            hud.guide = None;
            hud.ripple = None;
        }
        HudCommand::ClearMarks => {
            hud.marks.clear();
            hud.marks_started = None;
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
        HudCommand::Annotate { marks, ttl_ms } => {
            hud.visible = true;
            hud.guide = None;
            hud.ripple = None;
            hud.marks = marks;
            hud.marks_ttl = Duration::from_millis(ttl_ms.max(1));
            hud.marks_started = Some(Instant::now());
        }
    }
}

/// Where a mark's text pill starts, in physical screen pixels.
fn label_origin(mark: &HudMark) -> (i32, i32) {
    match mark.kind {
        MarkKind::Arrow => {
            let lx = (mark.x1 + mark.x2) / 2 - 10;
            let above = mark.y1.min(mark.y2) - 28;
            let ly = if above >= 2 {
                above
            } else {
                mark.y1.max(mark.y2) + 10
            };
            (lx, ly)
        }
        _ => {
            if mark.y1 >= 30 {
                (mark.x1, mark.y1 - 28)
            } else {
                (mark.x1, mark.y2 + 6)
            }
        }
    }
}

fn estimated_label_width(mark: &HudMark) -> i32 {
    mark.label
        .as_deref()
        .map(|label| (label.chars().count() as i32 * 16 + 28).clamp(40, 520))
        .unwrap_or(0)
}

unsafe fn render(hud: &mut Hud) {
    if !hud.visible || !hud.has_content() {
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
    for mark in &hud.marks {
        let pad = match mark.kind {
            MarkKind::Arrow => 26,
            _ => 4,
        };
        min_x = min_x.min(mark.x1.min(mark.x2) - pad);
        min_y = min_y.min(mark.y1.min(mark.y2) - pad);
        max_x = max_x.max(mark.x1.max(mark.x2) + pad);
        max_y = max_y.max(mark.y1.max(mark.y2) + pad);
        if mark.label.is_some() {
            let (lx, ly) = label_origin(mark);
            min_x = min_x.min(lx - 2);
            min_y = min_y.min(ly - 2);
            max_x = max_x.max(lx + estimated_label_width(mark) + 2);
            max_y = max_y.max(ly + LABEL_HEIGHT + 2);
        }
    }
    let width = (max_x - min_x).max(1);
    let height = (max_y - min_y).max(1);
    if !hud.surface.ensure(width, height) {
        return;
    }
    {
        let bits = hud.surface.bits;
        let buffer = std::slice::from_raw_parts_mut(
            bits,
            (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4),
        );
        buffer.fill(0);
        if let Some((x1, y1, x2, y2)) = hud.guide {
            draw_guide(buffer, width, height, min_x, min_y, x1, y1, x2, y2);
        }
        for mark in &hud.marks {
            match mark.kind {
                MarkKind::Rect => draw_rect_mark(buffer, width, height, min_x, min_y, mark),
                MarkKind::Ellipse => draw_ellipse_mark(buffer, width, height, min_x, min_y, mark),
                MarkKind::Arrow => draw_arrow_mark(buffer, width, height, min_x, min_y, mark),
            }
        }
        if let Some((cx, cy, started)) = hud.ripple {
            let t = (started.elapsed().as_secs_f32() * 1000.0 / RIPPLE_MS).clamp(0.0, 1.0);
            draw_ripple(buffer, width, height, min_x, min_y, cx, cy, t);
        }
    }
    if hud.marks.iter().any(|mark| mark.label.is_some()) {
        draw_labels(&hud.surface, &hud.marks, min_x, min_y, width, height);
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

/// Rounded rectangle outline + translucent fill, shared by the action guide
/// and `rect` annotations.
#[allow(clippy::too_many_arguments)]
fn draw_round_box(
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
    let color = [248u8, 189u8, 56u8]; // #38BDF8 stored as BGRA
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

fn draw_rect_mark(
    buffer: &mut [u8],
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    mark: &HudMark,
) {
    draw_round_box(
        buffer, width, height, offset_x, offset_y, mark.x1, mark.y1, mark.x2, mark.y2,
    );
}

fn draw_ellipse_mark(
    buffer: &mut [u8],
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    mark: &HudMark,
) {
    let color = [248u8, 189u8, 56u8];
    let center_x = (mark.x1 + mark.x2) as f32 * 0.5;
    let center_y = (mark.y1 + mark.y2) as f32 * 0.5;
    let rx = ((mark.x2 - mark.x1).max(2) as f32) * 0.5;
    let ry = ((mark.y2 - mark.y1).max(2) as f32) * 0.5;
    let local_x1 = (mark.x1 - offset_x - 2).max(0);
    let local_y1 = (mark.y1 - offset_y - 2).max(0);
    let local_x2 = (mark.x2 - offset_x + 2).min(width - 1);
    let local_y2 = (mark.y2 - offset_y + 2).min(height - 1);
    for y in local_y1..=local_y2 {
        for x in local_x1..=local_x2 {
            let screen_x = x as f32 + offset_x as f32;
            let screen_y = y as f32 + offset_y as f32;
            let nx = (screen_x - center_x) / rx;
            let ny = (screen_y - center_y) / ry;
            let f = (nx * nx + ny * ny).sqrt();
            if f > 1.0 {
                continue;
            }
            // First-order pixel distance to the ellipse boundary.
            let gx = nx / rx;
            let gy = ny / ry;
            let gradient = (gx * gx + gy * gy).sqrt().max(1e-6);
            let distance = (1.0 - f) / gradient;
            if distance <= 2.5 {
                blend(buffer, width, height, x, y, color, 0.92);
            } else {
                blend(buffer, width, height, x, y, color, 0.10);
            }
        }
    }
}

fn draw_arrow_mark(
    buffer: &mut [u8],
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    mark: &HudMark,
) {
    let color = [0x66u8, 0xD1u8, 0xFFu8]; // #FFD166 stored as BGRA
    let sx = (mark.x1 - offset_x) as f32;
    let sy = (mark.y1 - offset_y) as f32;
    let tx = (mark.x2 - offset_x) as f32;
    let ty = (mark.y2 - offset_y) as f32;
    let dx = tx - sx;
    let dy = ty - sy;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let (ux, uy) = (dx / len, dy / len);
    let head_len = (len * 0.28).clamp(9.0, 22.0);
    let head_half = head_len * 0.46;
    let (px, py) = (-uy, ux);
    let local_x1 = ((sx.min(tx) - 6.0).floor() as i32).max(0);
    let local_y1 = ((sy.min(ty) - 6.0).floor() as i32).max(0);
    let local_x2 = ((sx.max(tx) + 6.0).ceil() as i32).min(width - 1);
    let local_y2 = ((sy.max(ty) + 6.0).ceil() as i32).min(height - 1);
    for y in local_y1..=local_y2 {
        for x in local_x1..=local_x2 {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Shaft: capsule of radius ~1.7 px from start to tip.
            let t = ((fx - sx) * ux + (fy - sy) * uy).clamp(0.0, len);
            let cx = sx + ux * t;
            let cy = sy + uy * t;
            let shaft_dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let shaft_alpha = ((2.6 - shaft_dist).clamp(0.0, 1.0)) * 0.95;
            // Arrow head: triangle from the tip back along the shaft.
            let rel_x = fx - tx;
            let rel_y = fy - ty;
            let along = -(rel_x * ux + rel_y * uy);
            let across = (rel_x * px + rel_y * py).abs();
            let head_alpha = if along >= 0.0 && along <= head_len {
                let half = head_half * (along / head_len);
                if across <= half + 0.8 {
                    ((half + 0.8 - across).clamp(0.0, 1.0) + 0.7).min(1.0) * 0.95
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let alpha = shaft_alpha.max(head_alpha);
            if alpha > 0.0 {
                blend(buffer, width, height, x, y, color, alpha);
            }
        }
    }
}

fn draw_guide(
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
    draw_round_box(buffer, width, height, offset_x, offset_y, x1, y1, x2, y2);
}

unsafe fn draw_labels(
    surface: &Surface,
    marks: &[HudMark],
    offset_x: i32,
    offset_y: i32,
    width: i32,
    height: i32,
) {
    let face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let font = CreateFontW(
        -LABEL_FONT_HEIGHT,
        0,
        0,
        0,
        FW_SEMIBOLD as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        ANTIALIASED_QUALITY as u32,
        (DEFAULT_PITCH as u32) | (FF_SWISS as u32),
        face.as_ptr(),
    );
    let previous = if font != 0 {
        SelectObject(surface.dc, font)
    } else {
        0
    };
    SetBkMode(surface.dc, TRANSPARENT as i32);
    SetTextColor(surface.dc, 0x00FC_FAF8); // COLORREF is 0x00BBGGRR → #F8FAFC
    for mark in marks {
        let Some(label) = mark.label.as_deref().filter(|value| !value.is_empty()) else {
            continue;
        };
        let wide: Vec<u16> = label.encode_utf16().collect();
        let mut text_size = SIZE { cx: 0, cy: 0 };
        if GetTextExtentPoint32W(surface.dc, wide.as_ptr(), wide.len() as i32, &mut text_size) == 0
        {
            continue;
        }
        let (lx, ly) = label_origin(mark);
        let pill_x = lx - offset_x;
        let pill_y = ly - offset_y;
        let pill_w = (text_size.cx + 16).max(20);
        let pill_h = LABEL_HEIGHT;
        if pill_x + pill_w < 0 || pill_y + pill_h < 0 || pill_x >= width || pill_y >= height {
            continue;
        }
        {
            let buffer = std::slice::from_raw_parts_mut(
                surface.bits,
                (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(4),
            );
            draw_pill(buffer, width, height, pill_x, pill_y, pill_w, pill_h);
        }
        let text_x = pill_x + 8;
        let text_y = pill_y + (pill_h - text_size.cy.max(1)) / 2;
        TextOutW(surface.dc, text_x, text_y, wide.as_ptr(), wide.len() as i32);
        // GDI antialiases text against the DIB but does not maintain the alpha
        // byte; the pill is opaque, so force its area fully opaque afterwards.
        {
            let buffer = std::slice::from_raw_parts_mut(
                surface.bits,
                (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(4),
            );
            let x_start = pill_x.max(0);
            let x_end = (pill_x + pill_w).min(width);
            let y_start = pill_y.max(0);
            let y_end = (pill_y + pill_h).min(height);
            for y in y_start..y_end {
                for x in x_start..x_end {
                    buffer[((y * width + x) * 4 + 3) as usize] = 255;
                }
            }
        }
    }
    if previous != 0 {
        SelectObject(surface.dc, previous);
    }
    if font != 0 {
        DeleteObject(font);
    }
}

/// Opaque dark rounded pill behind a label.
fn draw_pill(buffer: &mut [u8], width: i32, height: i32, x: i32, y: i32, w: i32, h: i32) {
    let color = [0x2Au8, 0x17u8, 0x0Fu8]; // #0F172A stored as BGRA
    let radius = 5.0f32;
    let center_x = x as f32 + w as f32 * 0.5;
    let center_y = y as f32 + h as f32 * 0.5;
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    for py in y.max(0)..(y + h).min(height) {
        for px in x.max(0)..(x + w).min(width) {
            let dx = (px as f32 + 0.5 - center_x).abs() - half_w + radius;
            let dy = (py as f32 + 0.5 - center_y).abs() - half_h + radius;
            let outside = dx.max(0.0).powi(2) + dy.max(0.0).powi(2);
            let distance = outside.sqrt() + dx.max(dy).min(0.0) - radius;
            if distance <= 0.5 {
                blend(buffer, width, height, px, py, color, 1.0);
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
