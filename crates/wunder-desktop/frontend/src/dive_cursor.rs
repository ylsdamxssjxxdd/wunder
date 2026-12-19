//! Dive 模式期间的系统指针提示。
//!
//! 进入 Dive（输入条显示或任务执行中）时把系统指针替换为按截图复刻的黑白
//! 描边箭头，隐藏输入条且没有任务执行时恢复。
//!
//! 光标位图 `assets/cursors/dive_cursor.png` 为 43×48 RGBA，黑色圆角箭头 +
//! 白色描边 + 柔和投影，热点在箭头尖端 (15, 10)。
//!
//! 平台行为：
//! - Windows：`CreateIconIndirect` 生成 32 位 alpha 光标，用 `SetSystemCursor`
//!   替换 `OCR_NORMAL`，退出时 `SystemParametersInfoW(SPI_SETCURSORS)` 重载
//!   用户原有系统光标方案。
//! - Linux/X11：在根窗口上定义同形状的黑白光标（1 位掩码，尽力而为；
//!   现代窗口常自带光标）；Wayland 无法修改系统光标，保持原样。
//! - 其它平台：无操作。

use std::cell::Cell;

pub(crate) const WIDTH: u32 = 43;
pub(crate) const HEIGHT: u32 = 48;
pub(crate) const HOTSPOT_X: u32 = 15;
pub(crate) const HOTSPOT_Y: u32 = 10;

const CURSOR_PNG: &[u8] = include_bytes!("../assets/cursors/dive_cursor.png");

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// 进入或退出 Dive 模式时调用；重复调用不会反复改系统设置。
pub fn set_active(active: bool) {
    if ACTIVE.with(|current| current.replace(active)) == active {
        return;
    }
    if active {
        enter();
    } else {
        leave();
    }
}

/// 进程退出前兜底恢复系统指针（Windows 强杀退出不会走析构）。
pub fn restore() {
    if ACTIVE.with(|current| current.replace(false)) {
        leave();
    }
}

fn enter() {
    #[cfg(windows)]
    windows::enter();
    #[cfg(target_os = "linux")]
    x11::enter();
}

fn leave() {
    #[cfg(windows)]
    windows::leave();
    #[cfg(target_os = "linux")]
    x11::leave();
}

/// 解码内置光标位图为 RGBA8，并校验尺寸。
fn cursor_rgba() -> Option<Vec<u8>> {
    let image = image::load_from_memory(CURSOR_PNG).ok()?.to_rgba8();
    if image.width() != WIDTH || image.height() != HEIGHT {
        return None;
    }
    Some(image.into_raw())
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleBitmap, DeleteObject, GetDC, ReleaseDC, SetBitmapBits,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyCursor, SetSystemCursor, SystemParametersInfoW, ICONINFO,
        OCR_NORMAL, SPI_SETCURSORS,
    };

    pub(super) fn enter() {
        let Some(mut rgba) = super::cursor_rgba() else {
            return;
        };
        let width = super::WIDTH as i32;
        let height = super::HEIGHT as i32;
        // CreateIconIndirect 需要 BGRA。
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        unsafe {
            let screen = GetDC(0);
            if screen == 0 {
                return;
            }
            let color = CreateCompatibleBitmap(screen, width, height);
            ReleaseDC(0, screen);
            if color == 0 {
                return;
            }
            if SetBitmapBits(
                color,
                rgba.len() as u32,
                rgba.as_ptr() as *const c_void,
            ) == 0
            {
                DeleteObject(color);
                return;
            }
            // 与系统/滑窗自定义光标一致：AND 掩码全 1，透明度交给 32 位
            // alpha 通道处理（Win7 起 CreateIconIndirect 支持 alpha 光标）。
            let mask_bits = vec![0xffu8; ((((width + 15) >> 4) << 1) * height) as usize];
            let mask = CreateBitmap(
                width,
                height,
                1,
                1,
                mask_bits.as_ptr() as *const c_void,
            );
            if mask == 0 {
                DeleteObject(color);
                return;
            }
            let info = ICONINFO {
                fIcon: 0,
                xHotspot: super::HOTSPOT_X,
                yHotspot: super::HOTSPOT_Y,
                hbmMask: mask,
                hbmColor: color,
            };
            let handle = CreateIconIndirect(&info);
            DeleteObject(color);
            DeleteObject(mask);
            if handle == 0 {
                return;
            }
            if SetSystemCursor(handle, OCR_NORMAL) == 0 {
                DestroyCursor(handle);
            }
        }
    }

    pub(super) fn leave() {
        unsafe {
            // 重新加载用户当前的系统光标方案，撤销 OCR_NORMAL 的临时替换。
            SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), 0);
        }
    }
}

#[cfg(target_os = "linux")]
mod x11 {
    use std::cell::RefCell;

    struct Active {
        xlib: x11_dl::xlib::Xlib,
        display: *mut x11_dl::xlib::Display,
        root: x11_dl::xlib::Window,
        source: x11_dl::xlib::Pixmap,
        mask: x11_dl::xlib::Pixmap,
        cursor: x11_dl::xlib::Cursor,
    }

    thread_local! {
        static CURSOR: RefCell<Option<Active>> = const { RefCell::new(None) };
    }

    /// 把 RGBA 位图压成 1 位掩码（LSB 在左，行按 8 位对齐）。
    fn bitmap(rgba: &[u8], predicate: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let width = super::WIDTH as usize;
        let height = super::HEIGHT as usize;
        let row_bytes = (width + 7) / 8;
        let mut out = vec![0u8; row_bytes * height];
        for y in 0..height {
            for x in 0..width {
                let pixel = &rgba[((y * width) + x) * 4..((y * width) + x) * 4 + 4];
                if predicate(pixel) {
                    out[y * row_bytes + x / 8] |= 1 << (x % 8);
                }
            }
        }
        out
    }

    pub(super) fn enter() {
        let Some(rgba) = super::cursor_rgba() else {
            return;
        };
        let xlib = match x11_dl::xlib::Xlib::open() {
            Ok(xlib) => xlib,
            Err(_) => return,
        };
        let width = super::WIDTH;
        let height = super::HEIGHT;
        // 实心黑色核心映射到前景色，其余形状（白色描边）映射到背景色；
        // 1 位 X 光标不保留半透明投影，但轮廓与截图一致。
        let mut core = bitmap(&rgba, |pixel| {
            pixel[3] >= 128
                && (u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2])) / 3 < 110
        });
        let mut shape = bitmap(&rgba, |pixel| pixel[3] >= 48);
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return;
            }
            let screen = (xlib.XDefaultScreen)(display);
            let root = (xlib.XDefaultRootWindow)(display);
            let source = (xlib.XCreatePixmapFromBitmapData)(
                display,
                root,
                core.as_mut_ptr() as *mut std::os::raw::c_char,
                width,
                height,
                1,
                0,
                1,
            );
            let mask = (xlib.XCreatePixmapFromBitmapData)(
                display,
                root,
                shape.as_mut_ptr() as *mut std::os::raw::c_char,
                width,
                height,
                1,
                0,
                1,
            );
            if source == 0 || mask == 0 {
                if source != 0 {
                    (xlib.XFreePixmap)(display, source);
                }
                if mask != 0 {
                    (xlib.XFreePixmap)(display, mask);
                }
                (xlib.XCloseDisplay)(display);
                return;
            }
            let mut foreground = x11_dl::xlib::XColor {
                pixel: (xlib.XBlackPixel)(display, screen),
                red: 0,
                green: 0,
                blue: 0,
                flags: 0,
                pad: 0,
            };
            let mut background = x11_dl::xlib::XColor {
                pixel: (xlib.XWhitePixel)(display, screen),
                red: 0,
                green: 0,
                blue: 0,
                flags: 0,
                pad: 0,
            };
            let cursor = (xlib.XCreatePixmapCursor)(
                display,
                source,
                mask,
                &mut foreground,
                &mut background,
                super::HOTSPOT_X,
                super::HOTSPOT_Y,
            );
            if cursor == 0 {
                (xlib.XFreePixmap)(display, source);
                (xlib.XFreePixmap)(display, mask);
                (xlib.XCloseDisplay)(display);
                return;
            }
            (xlib.XDefineCursor)(display, root, cursor);
            (xlib.XFlush)(display);
            // 连接必须保持打开：断开后 X 服务器会回收光标资源，定义随之失效。
            CURSOR.with(|slot| {
                *slot.borrow_mut() = Some(Active {
                    xlib,
                    display,
                    root,
                    source,
                    mask,
                    cursor,
                });
            });
        }
    }

    pub(super) fn leave() {
        CURSOR.with(|slot| {
            let Some(active) = slot.borrow_mut().take() else {
                return;
            };
            unsafe {
                (active.xlib.XUndefineCursor)(active.display, active.root);
                (active.xlib.XFreeCursor)(active.display, active.cursor);
                (active.xlib.XFreePixmap)(active.display, active.source);
                (active.xlib.XFreePixmap)(active.display, active.mask);
                (active.xlib.XFlush)(active.display);
                (active.xlib.XCloseDisplay)(active.display);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_cursor_matches_screenshot_geometry() {
        let rgba = super::cursor_rgba().expect("cursor png decodes");
        assert_eq!(rgba.len(), (super::WIDTH * super::HEIGHT * 4) as usize);
        assert!(super::HOTSPOT_X < super::WIDTH && super::HOTSPOT_Y < super::HEIGHT);
        // 热点落在黑色核心上，外圈存在不透明白色描边。
        let hot = ((super::HOTSPOT_Y * super::WIDTH + super::HOTSPOT_X) * 4) as usize;
        assert!(rgba[hot + 3] >= 200 && rgba[hot..hot + 3].iter().all(|c| *c < 40));
        let white = rgba
            .chunks_exact(4)
            .filter(|p| p[3] >= 200 && p[..3].iter().all(|c| *c > 230))
            .count();
        assert!(white > 100, "expected white outline pixels, got {white}");
    }
}
