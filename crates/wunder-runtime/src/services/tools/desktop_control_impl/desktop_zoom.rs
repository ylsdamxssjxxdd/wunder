//! `action=zoom`：把当前截图的一块区域放大并叠加坐标刻度，供模型精确测量
//! 小目标（顶栏图标、工具栏按钮等）的像素 bbox。
//!
//! 整屏截图里十几像素的目标经模型视觉编码后只剩很少的 patch，直接估计坐标
//! 误差可达数十像素；先局部放大再点击才是稳定的做法。输出图由三部分组成：
//! 顶部 x 刻度带、左侧 y 刻度带、放大后的画面。刻度数字与网格线全部是
//! **原截图**的像素坐标，模型读数后可以直接把同一个坐标系交给后续动作。

use super::BBox;
use anyhow::{anyhow, Result};
use image::{Rgba, RgbaImage};

/// 左侧 y 刻度带宽度（像素）。
pub(crate) const RULER_LEFT: u32 = 64;
/// 顶部 x 刻度带高度（像素）。
pub(crate) const RULER_TOP: u32 = 24;
/// 放大后的画面长边上限：留在 1568/2048 视觉侧缩图阈值以下，放大结果不会被
/// 二次缩回。
const TARGET_LONG_SIDE: u32 = 1400;
/// 目标很小时不放大那几十像素了事，而是保留一块上下文，避免裁出一张只有
/// 几个像素的图。
const MIN_REGION_WIDTH: i32 = 320;
const MIN_REGION_HEIGHT: i32 = 240;
const MAX_SCALE: u32 = 8;
/// 相邻刻度数字至少隔这么远，太密就换大一档步长。
const MIN_LABEL_SPACING: u32 = 56;
const GRID_STEPS: [i32; 6] = [10, 20, 50, 100, 200, 500];

const RULER_BG: [u8; 4] = [24, 28, 36, 255];
const RULER_FG: [u8; 3] = [236, 242, 250];
const GRID_RGB: [u8; 3] = [0x38, 0xBD, 0xF8];
const GRID_MIX: f32 = 0.45;
const TEXT_SCALE: u32 = 2;

/// 5x7 点阵数字（每行 5 位，最高位在左）。刻度只画数字，够用且无字体依赖。
const DIGITS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
    ],
    [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

/// 一次放大观察的区域与输出尺寸。坐标全部在原截图的像素空间里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ZoomPlan {
    pub(crate) x1: i32,
    pub(crate) y1: i32,
    /// 右边界（开区间）。
    pub(crate) x2: i32,
    /// 下边界（开区间）。
    pub(crate) y2: i32,
    pub(crate) scale: u32,
    pub(crate) grid_step: i32,
    pub(crate) out_width: u32,
    pub(crate) out_height: u32,
}

/// 把模型给的大致 bbox 收敛成合法的放大区域。
///
/// 小框（例如只框住一个 16px 图标）会以中心为基准扩到最小上下文尺寸，
/// 再夹进截图画幅内；放大倍数取能让长边尽量接近 `TARGET_LONG_SIDE` 的
/// 整数，方便模型按放大图读数。
pub(crate) fn plan_zoom(bbox: &BBox, image_w: i32, image_h: i32) -> Result<ZoomPlan> {
    if image_w <= 0 || image_h <= 0 {
        return Err(anyhow!("zoom needs a non-empty screenshot"));
    }
    let left = bbox.x1.min(bbox.x2).clamp(0, image_w);
    let right = bbox.x1.max(bbox.x2).clamp(0, image_w);
    let top = bbox.y1.min(bbox.y2).clamp(0, image_h);
    let bottom = bbox.y1.max(bbox.y2).clamp(0, image_h);
    let cx = (left + right) / 2;
    let cy = (top + bottom) / 2;
    let want_w = (right - left).max(MIN_REGION_WIDTH).min(image_w);
    let want_h = (bottom - top).max(MIN_REGION_HEIGHT).min(image_h);
    let x1 = (cx - want_w / 2).clamp(0, (image_w - want_w).max(0));
    let y1 = (cy - want_h / 2).clamp(0, (image_h - want_h).max(0));
    let x2 = (x1 + want_w).min(image_w);
    let y2 = (y1 + want_h).min(image_h);
    if x2 <= x1 || y2 <= y1 {
        return Err(anyhow!("zoom region is empty"));
    }
    let region_w = (x2 - x1) as u32;
    let region_h = (y2 - y1) as u32;
    let scale = (TARGET_LONG_SIDE / region_w.max(region_h).max(1)).clamp(1, MAX_SCALE);
    let grid_step = GRID_STEPS
        .iter()
        .copied()
        .find(|step| (*step as u32) * scale >= MIN_LABEL_SPACING)
        .unwrap_or(GRID_STEPS[GRID_STEPS.len() - 1]);
    let out_width = RULER_LEFT + region_w * scale;
    let out_height = RULER_TOP + region_h * scale;
    Ok(ZoomPlan {
        x1,
        y1,
        x2,
        y2,
        scale,
        grid_step,
        out_width,
        out_height,
    })
}

pub(crate) fn adds_information(plan: &ZoomPlan, image_w: i32, image_h: i32) -> bool {
    !(plan.scale == 1 && plan.x1 == 0 && plan.y1 == 0 && plan.x2 == image_w && plan.y2 == image_h)
}

/// 渲染放大图（RGBA 原始字节，尺寸为 `plan.out_width x plan.out_height`）。
pub(crate) fn render_zoom_rgba(source: &RgbaImage, plan: &ZoomPlan) -> Result<Vec<u8>> {
    let (source_w, source_h) = source.dimensions();
    if plan.x1 < 0
        || plan.y1 < 0
        || plan.x2 <= plan.x1
        || plan.y2 <= plan.y1
        || plan.x2 as u32 > source_w
        || plan.y2 as u32 > source_h
    {
        return Err(anyhow!("zoom region is outside the screenshot"));
    }
    let region_w = (plan.x2 - plan.x1) as u32;
    let region_h = (plan.y2 - plan.y1) as u32;
    let content_w = region_w * plan.scale;
    let content_h = region_h * plan.scale;
    if RULER_LEFT + content_w != plan.out_width || RULER_TOP + content_h != plan.out_height {
        return Err(anyhow!("zoom plan size does not match the rendered image"));
    }
    let crop =
        image::imageops::crop_imm(source, plan.x1 as u32, plan.y1 as u32, region_w, region_h)
            .to_image();
    let scaled = image::imageops::resize(
        &crop,
        content_w,
        content_h,
        image::imageops::FilterType::Lanczos3,
    );
    let mut canvas = RgbaImage::from_pixel(plan.out_width, plan.out_height, Rgba(RULER_BG));
    for (x, y, pixel) in scaled.enumerate_pixels() {
        canvas.put_pixel(RULER_LEFT + x, RULER_TOP + y, *pixel);
    }
    // 网格线：只画在内容区，按原截图像素坐标的步长倍数落线。
    let first_x = (plan.x1 / plan.grid_step + 1) * plan.grid_step;
    let mut tick = first_x;
    while tick < plan.x2 {
        if tick > plan.x1 {
            let px = RULER_LEFT + (tick - plan.x1) as u32 * plan.scale;
            for y in 0..content_h {
                blend_pixel(&mut canvas, px, RULER_TOP + y, GRID_RGB, GRID_MIX);
            }
            draw_ruler_label_x(&mut canvas, tick, px);
        }
        tick += plan.grid_step;
    }
    let first_y = (plan.y1 / plan.grid_step + 1) * plan.grid_step;
    let mut tick = first_y;
    while tick < plan.y2 {
        if tick > plan.y1 {
            let py = RULER_TOP + (tick - plan.y1) as u32 * plan.scale;
            for x in 0..content_w {
                blend_pixel(&mut canvas, RULER_LEFT + x, py, GRID_RGB, GRID_MIX);
            }
            draw_ruler_label_y(&mut canvas, tick, py);
        }
        tick += plan.grid_step;
    }
    // 刻度带与内容区之间的分隔线。
    for x in 0..plan.out_width {
        blend_pixel(&mut canvas, x, RULER_TOP - 1, RULER_FG, 0.35);
    }
    for y in 0..plan.out_height {
        blend_pixel(&mut canvas, RULER_LEFT - 1, y, RULER_FG, 0.35);
    }
    Ok(canvas.into_raw())
}

fn draw_ruler_label_x(canvas: &mut RgbaImage, value: i32, line_x: u32) {
    let text = value.to_string();
    let width = text_width(&text, TEXT_SCALE);
    let text_height = 7 * TEXT_SCALE;
    let x =
        (line_x as i32 - width as i32 / 2).clamp(0, (canvas.width() as i32 - width as i32).max(0));
    let y = ((RULER_TOP.saturating_sub(text_height)) / 2) as i32;
    draw_text(canvas, &text, x, y, TEXT_SCALE, RULER_FG);
}

fn draw_ruler_label_y(canvas: &mut RgbaImage, value: i32, line_y: u32) {
    let text = value.to_string();
    let width = text_width(&text, TEXT_SCALE);
    let height = 7 * TEXT_SCALE;
    let x = (RULER_LEFT as i32 - 6 - width as i32).max(2);
    let y = (line_y as i32 - height as i32 / 2)
        .clamp(0, (canvas.height() as i32 - height as i32).max(0));
    draw_text(canvas, &text, x, y, TEXT_SCALE, RULER_FG);
}

fn text_width(text: &str, scale: u32) -> u32 {
    let chars = text.chars().count() as u32;
    (chars * 6).saturating_sub(1) * scale
}

fn draw_text(canvas: &mut RgbaImage, text: &str, x: i32, y: i32, scale: u32, color: [u8; 3]) {
    let mut cursor = x;
    let step = (6 * scale) as i32;
    for ch in text.chars() {
        let Some(digit) = ch.to_digit(10) else {
            cursor += step;
            continue;
        };
        let glyph = &DIGITS[digit as usize];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if bits & (1 << (4 - col)) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = cursor + (col * scale + dx) as i32;
                        let py = y + (row as u32 * scale + dy) as i32;
                        if px < 0 || py < 0 {
                            continue;
                        }
                        let (px, py) = (px as u32, py as u32);
                        if px < canvas.width() && py < canvas.height() {
                            canvas.put_pixel(px, py, Rgba([color[0], color[1], color[2], 255]));
                        }
                    }
                }
            }
        }
        cursor += step;
    }
}

fn blend_pixel(canvas: &mut RgbaImage, x: u32, y: u32, color: [u8; 3], mix: f32) {
    if x >= canvas.width() || y >= canvas.height() {
        return;
    }
    let pixel = canvas.get_pixel_mut(x, y);
    for channel in 0..3 {
        let base = f32::from(pixel[channel]);
        let overlay = f32::from(color[channel]);
        pixel[channel] = (base + (overlay - base) * mix).round().clamp(0.0, 255.0) as u8;
    }
    pixel[3] = 255;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_bbox_expands_to_context_and_zooms_in() {
        let plan = plan_zoom(
            &BBox {
                x1: 1590,
                y1: 6,
                x2: 1606,
                y2: 20,
            },
            1920,
            1080,
        )
        .expect("plan zoom");
        assert_eq!(plan.scale, 4);
        assert!(plan.x2 - plan.x1 >= MIN_REGION_WIDTH);
        assert!(plan.y2 - plan.y1 >= MIN_REGION_HEIGHT);
        assert!(plan.x1 >= 0 && plan.x2 <= 1920 && plan.y1 >= 0 && plan.y2 <= 1080);
        assert!(plan.out_width <= 1500);
        assert!(plan.out_height <= 1080 + RULER_TOP);
        // 网格步长必须保证相邻数字放得下。
        assert!(plan.grid_step as u32 * plan.scale >= MIN_LABEL_SPACING);
        assert!(adds_information(&plan, 1920, 1080));
    }

    #[test]
    fn region_clamps_to_image_edges() {
        let plan = plan_zoom(
            &BBox {
                x1: 1900,
                y1: 1070,
                x2: 1920,
                y2: 1080,
            },
            1920,
            1080,
        )
        .expect("plan zoom");
        assert_eq!((plan.x1, plan.x2), (1920 - MIN_REGION_WIDTH, 1920));
        assert_eq!((plan.y1, plan.y2), (1080 - MIN_REGION_HEIGHT, 1080));
    }

    #[test]
    fn full_screen_request_keeps_native_scale() {
        let plan = plan_zoom(
            &BBox {
                x1: 0,
                y1: 0,
                x2: 1920,
                y2: 1080,
            },
            1920,
            1080,
        )
        .expect("plan zoom");
        assert_eq!(plan.scale, 1);
        assert_eq!((plan.x1, plan.y1, plan.x2, plan.y2), (0, 0, 1920, 1080));
        assert!(!adds_information(&plan, 1920, 1080));
    }

    #[test]
    fn render_draws_ruler_and_grid_at_original_pixel_coords() {
        let source = RgbaImage::from_pixel(400, 300, Rgba([0, 0, 0, 255]));
        let plan = plan_zoom(
            &BBox {
                x1: 100,
                y1: 80,
                x2: 140,
                y2: 110,
            },
            400,
            300,
        )
        .expect("plan zoom");
        let rgba = render_zoom_rgba(&source, &plan).expect("render zoom");
        let out = RgbaImage::from_raw(plan.out_width, plan.out_height, rgba).expect("image");
        assert_eq!(out.dimensions(), (plan.out_width, plan.out_height));
        // 第一条竖网格线落在 (tick - x1) * scale + RULER_LEFT，颜色偏青。
        let first_tick = (plan.x1 / plan.grid_step + 1) * plan.grid_step;
        assert!(first_tick > plan.x1);
        let grid_x = RULER_LEFT + (first_tick - plan.x1) as u32 * plan.scale;
        let sample = out.get_pixel(grid_x, RULER_TOP + 2);
        assert!(
            sample[2] > sample[0] + 20,
            "grid line must be cyan blended over content: {sample:?}"
        );
        // 顶部与左侧刻度带里都有亮色数字像素。
        let top_bright =
            (0..RULER_TOP).any(|y| (0..plan.out_width).any(|x| out.get_pixel(x, y)[0] > 150));
        assert!(top_bright, "top ruler must contain a label");
        let left_bright =
            (0..plan.out_height).any(|y| (0..RULER_LEFT).any(|x| out.get_pixel(x, y)[0] > 150));
        assert!(left_bright, "left ruler must contain a label");
    }
}
