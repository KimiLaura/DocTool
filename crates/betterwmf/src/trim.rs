//! Crop an EMF to its visible content.
//!
//! AutoCAD often exports a drawing inside a larger frame: a white background
//! rectangle (or white-on-white geometry) inflates `rclFrame`, so Word/WPS
//! pastes a mostly blank picture. The frame, not `rclBounds`, decides the
//! paste size during playback, so the fix is to render the picture once,
//! find the non-white pixels, and move `rclFrame`/`rclBounds` onto that box.

use emf_core::records::{EMR_CREATEPEN, EMR_EXTCREATEPEN, PS_GEOMETRIC, PS_NULL, PS_STYLE_MASK};
use emf_core::{i32_at, u32_at, write_i32, write_u32, EmfFile, Rect, Size};
use image::RgbaImage;

use crate::render;

/// Pixels with every channel at least this bright count as blank paper.
const WHITE_LEVEL: u8 = 250;
/// Rendering width used to find the content box. Wider is more precise but
/// slower; 2048 px resolves hairlines in normal CAD copies.
const SCAN_WIDTH: u32 = 2048;
/// Keep the scan bitmap's height reasonable for extreme aspect ratios.
const SCAN_MAX_HEIGHT: u32 = 8192;

#[derive(Clone, Copy, Debug)]
pub struct TrimResult {
    pub cropped: bool,
    /// How much the content was enlarged to fill the requested frame width.
    pub zoom: f32,
    pub frame_mm: (f32, f32),
}

/// Remove blank margins. `target_width_mm` is the final paste width; when it
/// is `None` the remaining content keeps its current physical size.
pub fn trim_blank(
    file: &mut EmfFile,
    data: &[u8],
    margin_mm: f32,
    target_width_mm: Option<f32>,
) -> Result<TrimResult, String> {
    let old_frame = file.header.frame;
    if old_frame.width() <= 0 || old_frame.height() <= 0 {
        return Err("empty EMF frame".into());
    }

    let (render_w, render_h) = scan_size(&file.header);
    let image = render::render_emf(data, render_w, render_h)?;
    let Some((x0, y0, x1, y1)) = visible_box(&image) else {
        return Err("picture is entirely white".into());
    };

    // Margin in render pixels, using the frame's own millimetres-per-pixel.
    let mm_per_px_x = old_frame.width() as f64 / 100.0 / render_w as f64;
    let mm_per_px_y = old_frame.height() as f64 / 100.0 / render_h as f64;
    let margin = margin_mm.max(0.0) as f64;
    let mx = (margin / mm_per_px_x).ceil() as i64 + 1;
    let my = (margin / mm_per_px_y).ceil() as i64 + 1;
    let x0 = (x0 as i64 - mx).max(0) as u32;
    let y0 = (y0 as i64 - my).max(0) as u32;
    let x1 = ((x1 as i64 + mx) as u32).min(render_w - 1);
    let y1 = ((y1 as i64 + my) as u32).min(render_h - 1);

    // Nothing to gain if the content already covers the frame.
    let cover_w = (x1 - x0 + 1) as f64 / render_w as f64;
    let cover_h = (y1 - y0 + 1) as f64 / render_h as f64;
    if cover_w > 0.995 && cover_h > 0.995 {
        return Ok(no_change(&file.header));
    }
    // A stray antialiased pixel would otherwise zoom the picture absurdly.
    if x1 - x0 < 3 || y1 - y0 < 3 {
        return Err("visible content too small to trim".into());
    }

    // Render pixel → 0.01 mm in the current frame.
    let to_frame_x = |x: u32| -> f64 {
        old_frame.left as f64 + (x as f64 / render_w as f64) * old_frame.width() as f64
    };
    let to_frame_y = |y: u32| -> f64 {
        old_frame.top as f64 + (y as f64 / render_h as f64) * old_frame.height() as f64
    };
    let mut crop = Rect::new(
        to_frame_x(x0).round() as i32,
        to_frame_y(y0).round() as i32,
        to_frame_x(x1 + 1).round() as i32,
        to_frame_y(y1 + 1).round() as i32,
    );
    // Never grow past the original frame.
    crop.left = crop.left.max(old_frame.left);
    crop.top = crop.top.max(old_frame.top);
    crop.right = crop.right.min(old_frame.right);
    crop.bottom = crop.bottom.min(old_frame.bottom);
    if crop.width() <= 1 || crop.height() <= 1 {
        return Ok(no_change(&file.header));
    }

    // Bounds are reference-device pixels; keep them consistent with the
    // cropped frame (playback scales via frame and the device resolution).
    let px_per_mm = file.header.px_per_mm() as f64;
    let device = |v: i32| -> i32 { (v as f64 / 100.0 * px_per_mm).round() as i32 };
    let bounds = Rect::new(
        device(crop.left),
        device(crop.top),
        device(crop.right),
        device(crop.bottom),
    );

    let zoom = match target_width_mm {
        Some(width) if width.is_finite() && width > 0.0 => {
            width as f64 * 100.0 / crop.width() as f64
        }
        _ => 1.0,
    };
    if !zoom.is_finite() || zoom <= 0.0 {
        return Err(format!("invalid trim zoom {zoom}"));
    }

    file.header.frame = scale_rect(crop, zoom);
    if (zoom - 1.0).abs() > 1e-4 {
        let mm = file.header.millimeters;
        file.header.millimeters = Size {
            cx: (mm.cx as f64 * zoom).round().max(1.0) as i32,
            cy: (mm.cy as f64 * zoom).round().max(1.0) as i32,
        };
        if let Some(um) = file.header.micrometers {
            if um.cx > 0 && um.cy > 0 {
                file.header.micrometers = Some(Size {
                    cx: (um.cx as f64 * zoom).round().max(1.0) as i32,
                    cy: (um.cy as f64 * zoom).round().max(1.0) as i32,
                });
            }
        }
        // Enlarging the picture also enlarges pen widths on paper. Undo that
        // so min_line_mm etc. keep their meaning after fitting.
        scale_geometric_pens(file, zoom);
    }
    file.header.bounds = bounds;

    let (w, h) = file.header.frame_mm();
    Ok(TrimResult {
        cropped: true,
        zoom: zoom as f32,
        frame_mm: (w, h),
    })
}

fn no_change(header: &emf_core::EmfHeader) -> TrimResult {
    let (w, h) = header.frame_mm();
    TrimResult {
        cropped: false,
        zoom: 1.0,
        frame_mm: (w, h),
    }
}

fn scan_size(header: &emf_core::EmfHeader) -> (u32, u32) {
    let mut w = SCAN_WIDTH;
    let mut h = render::preview_size(header, w).1;
    if h > SCAN_MAX_HEIGHT {
        w = ((w as f64 * SCAN_MAX_HEIGHT as f64 / h as f64).round() as u32).max(256);
        h = render::preview_size(header, w).1.min(SCAN_MAX_HEIGHT);
    }
    (w.max(1), h.max(1))
}

/// Inclusive bounding box of pixels that are not near-white.
fn visible_box(image: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = image.dimensions();
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    for (x, y, px) in image.enumerate_pixels() {
        let [r, g, b, _] = px.0;
        if r < WHITE_LEVEL || g < WHITE_LEVEL || b < WHITE_LEVEL {
            found = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    found.then_some((min_x, min_y, max_x, max_y))
}

fn scale_rect(rect: Rect, zoom: f64) -> Rect {
    Rect::new(
        (rect.left as f64 * zoom).round() as i32,
        (rect.top as f64 * zoom).round() as i32,
        (rect.right as f64 * zoom).round() as i32,
        (rect.bottom as f64 * zoom).round() as i32,
    )
}

/// Divide geometric pen widths by `zoom`, compensating for the picture
/// enlargement so line widths on paper stay the same.
fn scale_geometric_pens(file: &mut EmfFile, zoom: f64) {
    for rec in &mut file.records {
        match rec.kind {
            EMR_EXTCREATEPEN => {
                let style = u32_at(&rec.data, 28).unwrap_or(0);
                if style & PS_GEOMETRIC != 0 {
                    let width = u32_at(&rec.data, 32).unwrap_or(0);
                    if width > 1 {
                        let new = ((width as f64 / zoom).round() as u32).max(1);
                        write_u32(&mut rec.data, 32, new);
                    }
                }
            }
            EMR_CREATEPEN => {
                let style = u32_at(&rec.data, 12).unwrap_or(0);
                if (style & PS_STYLE_MASK) == PS_NULL {
                    continue;
                }
                let width = i32_at(&rec.data, 16).unwrap_or(0);
                if width > 1 {
                    let new = ((width as f64 / zoom).round() as i32).max(1);
                    write_i32(&mut rec.data, 16, new);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn finds_tight_content_box() {
        let mut image = RgbaImage::from_pixel(10, 12, Rgba([255, 255, 255, 255]));
        image.put_pixel(3, 4, Rgba([0, 0, 0, 255]));
        image.put_pixel(6, 9, Rgba([10, 255, 255, 255]));
        assert_eq!(visible_box(&image), Some((3, 4, 6, 9)));
    }

    #[test]
    fn ignores_near_white_pixels() {
        let mut image = RgbaImage::from_pixel(8, 8, Rgba([255, 255, 255, 255]));
        image.put_pixel(2, 2, Rgba([250, 250, 250, 255]));
        image.put_pixel(5, 5, Rgba([254, 255, 255, 255]));
        assert_eq!(visible_box(&image), None);
    }
}
