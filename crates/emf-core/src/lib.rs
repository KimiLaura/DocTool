//! Core EMF parsing, diagnostics and rewriting for BetterWMF.

pub mod diagnostics;
pub mod header;
pub mod mapping;
pub mod optimize;
pub mod reader;
pub mod records;

pub use diagnostics::{
    diagnose, is_mostly_raster, raster_summary, BrushInfo, Diagnostics, FontInfo, HeaderSummary,
    MappingSummary, PenInfo, RasterSummary, TextMode, TextSample, TextSummary,
};
pub use header::{EmfError, EmfHeader, Rect, Size, EMF_SIGNATURE};
pub use mapping::{analyze_pens, PenScales};
pub use optimize::{
    optimize, ColorOptions, FrameOptions, LineOptions, OptimizeOptions, OptimizeReport, TextOptions,
};
pub use reader::{EmfFile, Record};

/// Parse `RRGGBB` or `#RRGGBB` into a COLORREF (`0x00BBGGRR`).
pub fn parse_hex_color(s: &str) -> Option<u32> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some(rgb_colorref((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[inline]
pub fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    data.get(off..off + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

#[inline]
pub fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    data.get(off..off + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
pub fn i32_at(data: &[u8], off: usize) -> Option<i32> {
    u32_at(data, off).map(|v| v as i32)
}

#[inline]
pub fn f32_at(data: &[u8], off: usize) -> Option<f32> {
    u32_at(data, off).map(f32::from_bits)
}

#[inline]
pub fn rect_at(data: &[u8], off: usize) -> Option<Rect> {
    Some(Rect {
        left: i32_at(data, off)?,
        top: i32_at(data, off + 4)?,
        right: i32_at(data, off + 8)?,
        bottom: i32_at(data, off + 12)?,
    })
}

#[inline]
pub fn write_u16(data: &mut [u8], off: usize, v: u16) -> bool {
    if let Some(dst) = data.get_mut(off..off + 2) {
        dst.copy_from_slice(&v.to_le_bytes());
        true
    } else {
        false
    }
}

#[inline]
pub fn write_u32(data: &mut [u8], off: usize, v: u32) -> bool {
    if let Some(dst) = data.get_mut(off..off + 4) {
        dst.copy_from_slice(&v.to_le_bytes());
        true
    } else {
        false
    }
}

#[inline]
pub fn write_i32(data: &mut [u8], off: usize, v: i32) -> bool {
    write_u32(data, off, v as u32)
}

#[inline]
pub fn write_rect(data: &mut [u8], off: usize, r: Rect) -> bool {
    write_i32(data, off, r.left)
        && write_i32(data, off + 4, r.top)
        && write_i32(data, off + 8, r.right)
        && write_i32(data, off + 12, r.bottom)
}

/// COLORREF is 0x00BBGGRR.
#[inline]
pub fn colorref_rgb(c: u32) -> (u8, u8, u8) {
    (
        (c & 0xFF) as u8,
        ((c >> 8) & 0xFF) as u8,
        ((c >> 16) & 0xFF) as u8,
    )
}

#[inline]
pub fn rgb_colorref(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[inline]
pub fn is_near_white(c: u32, threshold: u8) -> bool {
    let (r, g, b) = colorref_rgb(c);
    r >= threshold && g >= threshold && b >= threshold
}

pub fn utf16z_from_bytes(data: &[u8], off: usize, max_units: usize) -> Option<String> {
    let end = off.checked_add(max_units * 2)?;
    let slice = data.get(off..end)?;
    let units: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

pub fn utf16_string(data: &[u8], off: usize, units: usize) -> Option<String> {
    let end = off.checked_add(units * 2)?;
    let slice = data.get(off..end)?;
    let units: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

pub fn ansi_string(data: &[u8], off: usize, len: usize) -> Option<String> {
    let slice = data.get(off..off.checked_add(len)?)?;
    let bytes: Vec<u8> = slice.iter().copied().take_while(|&b| b != 0).collect();
    if bytes.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}
