use std::ffi::c_void;
use std::path::Path;
use std::ptr;

use emf_core::EmfHeader;
use image::{Rgba, RgbaImage};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteEnhMetaFile,
    DeleteObject, FillRect, GdiFlush, PlayEnhMetaFile, SelectObject, SetEnhMetaFileBits,
    BITMAPINFO, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HENHMETAFILE, HGDIOBJ,
};

/// Largest preview side, to keep the bitmap allocation sane.
pub const MAX_SIDE: u32 = 16_000;

/// GDI objects released in reverse order on every exit path.
struct Resources {
    hemf: HENHMETAFILE,
    hdc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
}

impl Drop for Resources {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_null() && !self.hdc.is_null() {
                SelectObject(self.hdc, self.old);
            }
            if !self.dib.is_null() {
                DeleteObject(self.dib as HGDIOBJ);
            }
            if !self.hdc.is_null() {
                DeleteDC(self.hdc);
            }
            if !self.hemf.is_null() {
                DeleteEnhMetaFile(self.hemf);
            }
        }
    }
}

/// Preview size for `width` pixels, using the frame (paste) aspect ratio.
pub fn preview_size(header: &EmfHeader, width: u32) -> (u32, u32) {
    let w = width.clamp(1, MAX_SIDE);
    let (fw, fh) = (header.frame.width(), header.frame.height());
    let aspect = if fw > 0 && fh > 0 {
        fh as f32 / fw as f32
    } else {
        header.bounds.height().max(1) as f32 / header.bounds.width().max(1) as f32
    };
    let h = ((w as f32 * aspect).round() as u32).clamp(1, MAX_SIDE);
    (w, h)
}

/// Render an EMF byte stream with GDI on a white background. The EMF frame
/// is mapped to the whole `width` x `height` bitmap.
pub fn render_emf(data: &[u8], width: u32, height: u32) -> Result<RgbaImage, String> {
    if width == 0 || height == 0 {
        return Err("preview size must be non-zero".into());
    }
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!(
            "preview too large ({width}x{height}, max {MAX_SIDE})"
        ));
    }

    unsafe {
        let mut res = Resources {
            hemf: SetEnhMetaFileBits(data.len() as u32, data.as_ptr()),
            hdc: ptr::null_mut(),
            dib: ptr::null_mut(),
            old: ptr::null_mut(),
        };
        if res.hemf.is_null() {
            return Err("SetEnhMetaFileBits failed".into());
        }

        res.hdc = CreateCompatibleDC(ptr::null_mut());
        if res.hdc.is_null() {
            return Err("CreateCompatibleDC failed".into());
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of_val(&bmi.bmiHeader) as u32;
        bmi.bmiHeader.biWidth = width as i32;
        bmi.bmiHeader.biHeight = -(height as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = ptr::null_mut();
        res.dib = CreateDIBSection(res.hdc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if res.dib.is_null() || bits.is_null() {
            return Err("CreateDIBSection failed".into());
        }
        res.old = SelectObject(res.hdc, res.dib as HGDIOBJ);

        let rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let brush = CreateSolidBrush(0x00FF_FFFF);
        FillRect(res.hdc, &rect, brush);
        DeleteObject(brush as HGDIOBJ);

        PlayEnhMetaFile(res.hdc, res.hemf, &rect);
        // Drawing is batched; make sure it reached the DIB before reading.
        GdiFlush();

        let len = width as usize * height as usize * 4;
        let slice = std::slice::from_raw_parts(bits as *const u8, len);
        let mut rgba = Vec::with_capacity(len);
        for px in slice.as_chunks::<4>().0 {
            // DIB is BGRA, top-down because biHeight is negative.
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| "failed to build RGBA image".to_string())
    }
}

pub fn render_emf_to_png(data: &[u8], width: u32, height: u32, path: &Path) -> Result<(), String> {
    render_emf(data, width, height)?
        .save(path)
        .map_err(|e| e.to_string())
}

/// Put two images next to each other with a grey divider.
pub fn side_by_side(left: &RgbaImage, right: &RgbaImage) -> RgbaImage {
    let gap = 16u32;
    let w = left.width() + gap + right.width();
    let h = left.height().max(right.height());
    let mut out = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
    for y in 0..h {
        for x in left.width()..left.width() + gap {
            out.put_pixel(x, y, Rgba([200, 200, 200, 255]));
        }
    }
    blit(&mut out, left, 0);
    blit(&mut out, right, left.width() + gap);
    out
}

fn blit(dst: &mut RgbaImage, src: &RgbaImage, x0: u32) {
    for (x, y, p) in src.enumerate_pixels() {
        dst.put_pixel(x0 + x, y, *p);
    }
}
