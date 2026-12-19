//! Dive 模式期间的系统指针提示。
//!
//! 进入 Dive（输入条显示或任务执行中）时把系统指针替换为按截图复刻的橙色
//! 描边箭头，隐藏输入条且没有任务执行时恢复。
//!
//! 光标位图 `assets/cursors/dive_cursor.png` 为 32×36 RGBA，橙色圆角箭头
//! （尖端亮琥珀到尾部深烧橙的渐变 + 倒角高光）+ 暖白描边 + 柔和投影；
//! 箭头在截图原型基础上顺时针旋转约 20°，尖端朝上而不偏左，
//! 热点在箭头尖端 (10, 6)。
//!
//! 平台行为：
//! - Windows：`CreateIconIndirect` 生成 32 位 alpha 光标（顶向下 32bpp DIB
//!   section + 按 alpha 生成的 1 位掩码，边缘保留抗锯齿），用 `SetSystemCursor`
//!   替换 `OCR_NORMAL`，退出时 `SystemParametersInfoW(SPI_SETCURSORS)` 重载
//!   用户原有系统光标方案。
//! - Linux/X11：优先用 libXcursor 创建 ARGB 光标（预乘 alpha，柔和投影与抗锯齿
//!   边缘完整保留），不可用时退回根窗口上的 1 位橙色光标；Wayland 无法修改
//!   系统光标，保持原样。
//! - 其它平台：无操作。

use std::cell::Cell;

pub(crate) const WIDTH: u32 = 32;
pub(crate) const HEIGHT: u32 = 36;
pub(crate) const HOTSPOT_X: u32 = 10;
pub(crate) const HOTSPOT_Y: u32 = 6;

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
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject, GetDC, RGBQUAD, ReleaseDC,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyCursor, ICONINFO, OCR_NORMAL, SetSystemCursor, SPI_SETCURSORS,
        SystemParametersInfoW,
    };

    pub(super) fn enter() {
        let Some(rgba) = super::cursor_rgba() else {
            return;
        };
        let width = super::WIDTH as i32;
        let height = super::HEIGHT as i32;
        let pixel_count = (width * height) as usize;
        // 顶向下 32 位 DIB：CreateDIBSection 保证 alpha 字节原样保留，菜单/光标
        // 渲染时才按 32 位透明度混合；CreateCompatibleBitmap + SetBitmapBits 的
        // 设备相关位图会在边缘丢掉 alpha，移动时出现锯齿闪烁。
        // 1 位 AND 掩码：alpha < 8 视为透明（位为 1），其余不透明（位为 0）。
        // CreateBitmap 的 1 位行按 16 位（2 字节）对齐，位内高位在左。
        let row_bytes = (((width as u32 + 15) / 16) * 2) as usize;
        let mut mask_bits = vec![0u8; row_bytes * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                if rgba[(y * width as usize + x) * 4 + 3] < 8 {
                    mask_bits[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        unsafe {
            let screen = GetDC(0);
            if screen == 0 {
                return;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color_info = BITMAPINFO {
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
                    rgbBlue: 0,
                    rgbGreen: 0,
                    rgbRed: 0,
                    rgbReserved: 0,
                }],
            };
            let color = CreateDIBSection(
                screen,
                &color_info,
                DIB_RGB_COLORS,
                &mut bits,
                0,
                0,
            );
            ReleaseDC(0, screen);
            if color == 0 || bits.is_null() {
                return;
            }
            let dest = std::slice::from_raw_parts_mut(bits as *mut u8, pixel_count * 4);
            for i in 0..pixel_count {
                let src = i * 4;
                // RGBA -> BGRA。
                dest[src] = rgba[src + 2];
                dest[src + 1] = rgba[src + 1];
                dest[src + 2] = rgba[src];
                dest[src + 3] = rgba[src + 3];
            }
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
            let icon_info = ICONINFO {
                fIcon: 0,
                xHotspot: super::HOTSPOT_X,
                yHotspot: super::HOTSPOT_Y,
                hbmMask: mask,
                hbmColor: color,
            };
            let handle = CreateIconIndirect(&icon_info);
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

    /// RGBA -> 预乘 ARGB（Xcursor 像素格式），保留半透明描边与投影。
    pub(super) fn argb_pixels(rgba: &[u8]) -> Vec<u32> {
        rgba.chunks_exact(4)
            .map(|pixel| {
                let alpha = u32::from(pixel[3]);
                let premultiply = |channel: u8| u32::from(channel) * alpha / 255;
                (alpha << 24)
                    | (premultiply(pixel[0]) << 16)
                    | (premultiply(pixel[1]) << 8)
                    | premultiply(pixel[2])
            })
            .collect()
    }

    fn argb_cursor(display: *mut x11_dl::xlib::Display, rgba: &[u8]) -> Option<x11_dl::xlib::Cursor> {
        let xcursor = x11_dl::xcursor::Xcursor::open().ok()?;
        let pixels = argb_pixels(rgba);
        unsafe {
            let image = (xcursor.XcursorImageCreate)(super::WIDTH as i32, super::HEIGHT as i32);
            if image.is_null() {
                return None;
            }
            let loaded = {
                let image = &mut *image;
                image.version = 1;
                image.size = super::WIDTH.max(super::HEIGHT);
                image.width = super::WIDTH;
                image.height = super::HEIGHT;
                image.xhot = super::HOTSPOT_X;
                image.yhot = super::HOTSPOT_Y;
                image.delay = 0;
                if image.pixels.is_null() {
                    image.pixels = pixels.as_ptr() as *mut u32;
                    let cursor = (xcursor.XcursorImageLoadCursor)(display, image);
                    // 指针已由 X 服务器内部复制，避免 XcursorImageDestroy 释放借用内存。
                    image.pixels = std::ptr::null_mut();
                    cursor
                } else {
                    std::ptr::copy_nonoverlapping(
                        pixels.as_ptr(),
                        image.pixels,
                        pixels.len(),
                    );
                    (xcursor.XcursorImageLoadCursor)(display, image)
                }
            };
            (xcursor.XcursorImageDestroy)(image);
            if loaded == 0 {
                None
            } else {
                Some(loaded)
            }
        }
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
        // 实心橙色核心映射到前景色，其余形状（暖白描边）映射到背景色；
        // 1 位 X 光标不保留渐变与半透明投影，但轮廓与主色一致。
        let mut core = bitmap(&rgba, |pixel| {
            pixel[3] >= 128
                && (u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2])) / 3 < 205
        });
        let mut shape = bitmap(&rgba, |pixel| pixel[3] >= 48);
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return;
            }
            let root = (xlib.XDefaultRootWindow)(display);
            // 首选 Xcursor ARGB 光标：抗锯齿边缘与柔和投影完整保留，移动时不再因
            // 1 位二值化边缘产生锯齿闪烁；libXcursor 不可用时退回 1 位光标。
            if let Some(cursor) = argb_cursor(display, &rgba) {
                (xlib.XDefineCursor)(display, root, cursor);
                (xlib.XFlush)(display);
                // 连接必须保持打开：断开后 X 服务器会回收光标资源，定义随之失效。
                CURSOR.with(|slot| {
                    *slot.borrow_mut() = Some(Active {
                        xlib,
                        display,
                        root,
                        source: 0,
                        mask: 0,
                        cursor,
                    });
                });
                return;
            }
            let screen = (xlib.XDefaultScreen)(display);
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
            // 1 位光标只能单色：前景取橙色主体，申请失败时退回黑色。
            let mut foreground = x11_dl::xlib::XColor {
                pixel: (xlib.XBlackPixel)(display, screen),
                red: 0xf2u16 * 257,
                green: 0x6au16 * 257,
                blue: 0x12u16 * 257,
                flags: x11_dl::xlib::DoRed | x11_dl::xlib::DoGreen | x11_dl::xlib::DoBlue,
                pad: 0,
            };
            let colormap = (xlib.XDefaultColormap)(display, screen);
            if (xlib.XAllocColor)(display, colormap, &mut foreground) == 0 {
                foreground.pixel = (xlib.XBlackPixel)(display, screen);
            }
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
                if active.source != 0 {
                    (active.xlib.XFreePixmap)(active.display, active.source);
                }
                if active.mask != 0 {
                    (active.xlib.XFreePixmap)(active.display, active.mask);
                }
                (active.xlib.XFlush)(active.display);
                (active.xlib.XCloseDisplay)(active.display);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_cursor_keeps_shape_and_orange_palette() {
        let rgba = super::cursor_rgba().expect("cursor png decodes");
        assert_eq!(rgba.len(), (super::WIDTH * super::HEIGHT * 4) as usize);
        assert!(super::HOTSPOT_X < super::WIDTH && super::HOTSPOT_Y < super::HEIGHT);
        // 热点落在不透明的橙色核心上：红通道最高、蓝通道最低。
        let hot = ((super::HOTSPOT_Y * super::WIDTH + super::HOTSPOT_X) * 4) as usize;
        assert!(rgba[hot + 3] >= 200);
        assert!(rgba[hot] > 200 && rgba[hot + 1] > 120 && rgba[hot + 2] < 160);
        // 外圈保留暖白描边，保证深色背景上的轮廓对比。
        let outline = rgba
            .chunks_exact(4)
            .filter(|p| p[3] >= 200 && p[0] > 235 && p[1] > 210 && p[2] > 185)
            .count();
        assert!(outline > 60, "expected warm outline pixels, got {outline}");
        // 核心为橙色而不是黑白：不透明像素里以暖色为主。
        let core = rgba
            .chunks_exact(4)
            .filter(|p| p[3] >= 200 && p[0] > 170 && p[1] < 210 && p[2] < 150)
            .count();
        assert!(core > 150, "expected orange core pixels, got {core}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn argb_cursor_pixels_are_premultiplied() {
        // 半透明白像素：alpha 保留，RGB 按 alpha 预乘。
        let pixels = super::x11::argb_pixels(&[255, 255, 255, 128, 0, 0, 0, 0]);
        assert_eq!(pixels[0] >> 24, 128);
        assert_eq!(pixels[0] & 0xff, 128);
        assert_eq!((pixels[0] >> 8) & 0xff, 128);
        assert_eq!((pixels[0] >> 16) & 0xff, 128);
        assert_eq!(pixels[1], 0);
    }
}
