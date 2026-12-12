use serde::Serialize;

use crate::mapping::{analyze_pens, PenScales};
use crate::records::*;
use crate::{
    colorref_rgb, i32_at, is_near_white, u16_at, u32_at, write_i32, write_u16, write_u32, EmfFile,
    Record,
};

#[derive(Clone, Debug)]
pub struct TextOptions {
    /// Minimum GDI font weight (100..=1000). Fonts that are already heavier
    /// keep their weight, so `400` effectively means "do not bold".
    pub weight: Option<i32>,
    /// Multiplier applied to the existing weight before the minimum.
    /// 1.0 means unchanged.
    pub scale: f32,
    /// Optional `lfQuality` override (0..=5).
    pub quality: Option<u8>,
    /// Optional font face override.
    pub face: Option<String>,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            weight: None,
            scale: 1.0,
            quality: None,
            face: None,
        }
    }
}

impl TextOptions {
    pub fn enabled(&self) -> bool {
        self.weight.is_some()
            || (self.scale - 1.0).abs() > f32::EPSILON
            || self.quality.is_some()
            || self.face.is_some()
    }

    fn resolve_weight(&self, old: i32) -> i32 {
        // 0 is FW_DONTCARE, which renders as FW_NORMAL.
        let base = if old <= 0 { 400 } else { old.min(1000) };
        let mut w = base;
        if (self.scale - 1.0).abs() > f32::EPSILON {
            w = (base as f32 * self.scale).round() as i32;
        }
        if let Some(min) = self.weight {
            w = w.max(min);
        }
        let w = w.clamp(1, 1000);
        if w == base {
            old
        } else {
            w
        }
    }
}

#[derive(Clone, Debug)]
pub struct LineOptions {
    /// Multiplier for every pen width as it appears on paper. 1.0 = unchanged.
    pub scale: f32,
    /// Minimum width on paper in millimetres (0 = off).
    pub min_mm: f32,
    /// Maximum width on paper in millimetres (0 = off).
    pub max_mm: f32,
    /// Convert cosmetic pens to geometric even when their width stays 1 px.
    pub force_geometric: bool,
    /// Width on paper in millimetres per pen colour (`COLORREF`, mm), like a
    /// plot style table. Matched against the pen's *original* colour and
    /// still limited by `min_mm` / `max_mm`.
    pub by_color: Vec<(u32, f32)>,
}

impl Default for LineOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            min_mm: 0.0,
            max_mm: 0.0,
            force_geometric: false,
            by_color: Vec::new(),
        }
    }
}

impl LineOptions {
    pub fn enabled(&self) -> bool {
        (self.scale - 1.0).abs() > f32::EPSILON
            || self.min_mm > 0.0
            || self.max_mm > 0.0
            || self.force_geometric
            || !self.by_color.is_empty()
    }

    /// Options that need to know how logical units map to paper.
    pub fn needs_mapping(&self) -> bool {
        self.min_mm > 0.0 || self.max_mm > 0.0 || !self.by_color.is_empty()
    }

    fn color_mm(&self, color: u32) -> Option<f32> {
        let c = color & 0x00FF_FFFF;
        self.by_color
            .iter()
            .find(|(k, mm)| (*k & 0x00FF_FFFF) == c && *mm > 0.0)
            .map(|(_, mm)| *mm)
    }

    /// New `(width, style)` for a pen, or `None` when nothing should change.
    ///
    /// * `style` / `width` use `EXTLOGPEN` semantics (type bits in `style`;
    ///   cosmetic widths are device pixels, geometric widths logical units).
    /// * `scale` is reference-device pixels per logical unit when the pen
    ///   draws, `None` when unknown (then only geometric widths are scaled
    ///   multiplicatively).
    /// * `px_per_mm` is reference-device pixels per millimetre on paper.
    pub fn resolve(
        &self,
        style: u32,
        width: i32,
        color: u32,
        scale: Option<f32>,
        px_per_mm: f32,
    ) -> Option<(i32, u32)> {
        if !self.enabled() {
            return None;
        }
        let kind = style & PS_STYLE_MASK;
        if kind == PS_NULL {
            return None;
        }
        let cosmetic = (style & PS_TYPE_MASK) != PS_GEOMETRIC;
        let has_scale = (self.scale - 1.0).abs() > f32::EPSILON;

        let Some(s) = scale.filter(|s| s.is_finite() && *s > 0.0) else {
            if cosmetic || !has_scale {
                return None;
            }
            let w = (width.max(1) as f32 * self.scale)
                .round()
                .clamp(1.0, i32::MAX as f32) as i32;
            return (w != width).then_some((w, style));
        };

        // Current width on the reference device, in pixels.
        let current_px = if cosmetic || width <= 0 {
            1.0
        } else {
            width as f32 * s
        };
        let mut px = match self.color_mm(color) {
            Some(mm) => mm * px_per_mm,
            None => current_px * self.scale,
        };
        if self.min_mm > 0.0 {
            px = px.max(self.min_mm * px_per_mm);
        }
        if self.max_mm > 0.0 {
            px = px.min(self.max_mm * px_per_mm);
        }
        if !px.is_finite() || px <= 0.0 {
            return None;
        }

        let mut new_style = style;
        if cosmetic {
            // A cosmetic pen is always exactly one device pixel; it has to
            // become geometric to get any wider.
            if !(self.force_geometric || px > 1.5) {
                return None;
            }
            new_style = (style & !PS_TYPE_MASK) | PS_GEOMETRIC;
            if kind == PS_ALTERNATE {
                new_style = (new_style & !PS_STYLE_MASK) | PS_DOT;
            }
            if is_dashed(new_style & PS_STYLE_MASK) {
                // Round caps would fill the gaps of a wide dashed line.
                new_style = (new_style & !PS_ENDCAP_MASK) | PS_ENDCAP_FLAT;
            }
        }

        let new_width = (px / s).round().clamp(1.0, i32::MAX as f32) as i32;
        if new_width == width && new_style == style {
            None
        } else {
            Some((new_width, new_style))
        }
    }
}

#[derive(Clone, Debug)]
pub struct ColorOptions {
    /// Map near-white strokes/text to `target` (normally black).
    pub white_to_black: bool,
    /// Minimum RGB channel value considered white (0..=255).
    pub white_threshold: u8,
    /// COLORREF target, default black.
    pub target: u32,
    /// Turn a black `SETBKCOLOR` into white.
    pub background_white: bool,
    /// Also remap white solid brushes (fills). Usually false, because white
    /// fills are invisible on a white page and turning them black is wrong.
    pub white_brushes: bool,
    /// Map *every* stroke, hatch and text colour to `target`, like
    /// monochrome.ctb. Solid fills keep their colour.
    pub monochrome: bool,
}

impl Default for ColorOptions {
    fn default() -> Self {
        Self {
            white_to_black: true,
            white_threshold: 250,
            target: 0,
            background_white: true,
            white_brushes: false,
            monochrome: false,
        }
    }
}

impl ColorOptions {
    /// New colour for a pen, hatch or text colour.
    pub fn map_stroke(&self, color: u32) -> Option<u32> {
        // PALETTEINDEX(): not an RGB value.
        if color >> 24 == 0x01 {
            return None;
        }
        let rgb = color & 0x00FF_FFFF;
        let target = self.target & 0x00FF_FFFF;
        if rgb == target {
            return None;
        }
        let hit =
            self.monochrome || (self.white_to_black && is_near_white(rgb, self.white_threshold));
        hit.then_some((color & 0xFF00_0000) | target)
    }

    /// New colour for a solid fill brush.
    pub fn map_fill(&self, color: u32) -> Option<u32> {
        if !self.white_brushes || color >> 24 == 0x01 {
            return None;
        }
        let rgb = color & 0x00FF_FFFF;
        let target = self.target & 0x00FF_FFFF;
        (rgb != target && is_near_white(rgb, self.white_threshold))
            .then_some((color & 0xFF00_0000) | target)
    }
}

#[derive(Clone, Debug, Default)]
pub struct FrameOptions {
    /// Paste width in millimetres; aspect ratio and content are preserved.
    pub width_mm: Option<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct OptimizeOptions {
    pub text: TextOptions,
    pub lines: LineOptions,
    pub colors: ColorOptions,
    pub frame: FrameOptions,
    /// Remove EMF+ comment records, forcing the plain-GDI fallback.
    pub strip_emf_plus: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct OptimizeReport {
    pub changed: bool,
    pub fonts_modified: usize,
    pub pens_modified: usize,
    /// `EMR_CREATEPEN` records rewritten as `EMR_EXTCREATEPEN` (keeps dashes).
    pub pens_rewritten: usize,
    /// Pens whose mm width could not be applied (drawn under mixed transforms).
    pub pens_skipped: usize,
    pub colors_modified: usize,
    pub records_removed: usize,
    /// Final paste size in millimetres.
    pub frame_mm: Option<(f32, f32)>,
    pub notes: Vec<String>,
}

pub fn optimize(file: &mut EmfFile, opts: &OptimizeOptions) -> OptimizeReport {
    let mut report = OptimizeReport::default();

    // Paste size first: millimetre line widths refer to the final size.
    if let Some(width_mm) = opts.frame.width_mm {
        match file.header.scale_frame_to_width_mm(width_mm) {
            Ok(true) => {
                report.changed = true;
                let (w, h) = file.header.frame_mm();
                report
                    .notes
                    .push(format!("paste size set to {w:.1} x {h:.1} mm"));
            }
            Ok(false) => {}
            Err(e) => report.notes.push(e),
        }
    }
    report.frame_mm = Some(file.header.frame_mm());
    let px_per_mm = file.header.px_per_mm();

    let pens: Option<PenScales> = opts.lines.enabled().then(|| analyze_pens(&*file));
    if let Some(p) = &pens {
        let conflicting = p.conflicting();
        if conflicting > 0 && opts.lines.needs_mapping() {
            report.notes.push(format!(
                "{conflicting} pen(s) are drawn under different transforms; mm widths skipped for them (line scale still applies)"
            ));
        }
        if p.stock_pen_draws > 0 {
            report.notes.push(format!(
                "{} drawing record(s) use stock pens, which cannot be widened",
                p.stock_pen_draws
            ));
        }
    }

    let emf_plus = file
        .records
        .iter()
        .filter(|r| r.kind == EMR_GDICOMMENT && is_emf_plus_comment(&r.data))
        .count();
    if emf_plus > 0 && !opts.strip_emf_plus {
        report.notes.push(format!(
            "{emf_plus} EMF+ comment(s) present: some Office versions draw EMF+ and ignore GDI changes (try strip_emf_plus)"
        ));
    }

    let old_records = std::mem::take(&mut file.records);
    let mut records = Vec::with_capacity(old_records.len());

    for (index, mut rec) in old_records.into_iter().enumerate() {
        if opts.strip_emf_plus && rec.kind == EMR_GDICOMMENT && is_emf_plus_comment(&rec.data) {
            report.records_removed += 1;
            report.changed = true;
            continue;
        }

        let pen_scale = pens.as_ref().and_then(|p| p.scale_for(index));
        if matches!(rec.kind, EMR_CREATEPEN | EMR_EXTCREATEPEN)
            && pens.is_some()
            && pen_scale.is_none()
            && opts.lines.needs_mapping()
        {
            report.pens_skipped += 1;
        }

        let changed = match rec.kind {
            EMR_EXTCREATEFONTINDIRECTW => rewrite_font(&mut rec.data, &opts.text, &mut report),
            EMR_EXTCREATEPEN => {
                rewrite_ext_pen(&mut rec.data, opts, pen_scale, px_per_mm, &mut report)
            }
            EMR_CREATEPEN => rewrite_pen(&mut rec, opts, pen_scale, px_per_mm, &mut report),
            EMR_CREATEBRUSHINDIRECT => rewrite_brush(&mut rec.data, &opts.colors, &mut report),
            EMR_SETTEXTCOLOR => rewrite_stroke_color(&mut rec.data, 8, &opts.colors, &mut report),
            EMR_SETBKCOLOR => rewrite_bk_color(&mut rec.data, &opts.colors, &mut report),
            EMR_SETPALETTEENTRIES => {
                // ihPal, iStart, cEntries, then PALETTEENTRY[] at 20.
                let n = u32_at(&rec.data, 16).unwrap_or(0) as usize;
                rewrite_palette(&mut rec.data, 20, n, &opts.colors, &mut report)
            }
            EMR_CREATEPALETTE => {
                // ihPal, LOGPALETTE { palVersion, palNumEntries, entries[] at 16 }.
                let n = u16_at(&rec.data, 14).unwrap_or(0) as usize;
                rewrite_palette(&mut rec.data, 16, n, &opts.colors, &mut report)
            }
            _ => false,
        };

        if changed {
            report.changed = true;
        }
        records.push(rec);
    }

    file.records = records;
    report
}

fn rewrite_font(d: &mut [u8], text: &TextOptions, report: &mut OptimizeReport) -> bool {
    // ihFont, then LOGFONTW: lfWeight at 28, lfQuality at 38, lfFaceName at 40.
    if !text.enabled() || d.len() < 104 {
        return false;
    }
    let mut changed = false;
    let old = i32_at(d, 28).unwrap_or(0);
    let new = text.resolve_weight(old);
    if new != old {
        changed |= write_i32(d, 28, new);
    }
    if let Some(q) = text.quality {
        if d[38] != q {
            d[38] = q;
            changed = true;
        }
    }
    if let Some(face) = &text.face {
        changed |= set_face_name(d, 40, 32, face);
    }
    if changed {
        report.fonts_modified += 1;
    }
    changed
}

fn rewrite_ext_pen(
    d: &mut [u8],
    opts: &OptimizeOptions,
    scale: Option<f32>,
    px_per_mm: f32,
    report: &mut OptimizeReport,
) -> bool {
    // ihPen, offBmi, cbBmi, offBits, cbBits, then EXTLOGPEN32 at 28:
    // elpPenStyle 28, elpWidth 32, elpBrushStyle 36, elpColor 40.
    if d.len() < 44 {
        return false;
    }
    let style = u32_at(d, 28).unwrap_or(0);
    let width = u32_at(d, 32).unwrap_or(0) as i32;
    let brush = u32_at(d, 36).unwrap_or(BS_SOLID);
    let color = u32_at(d, 40).unwrap_or(0);
    let mut changed = false;

    if let Some((w, s)) = opts.lines.resolve(style, width, color, scale, px_per_mm) {
        write_u32(d, 32, w as u32);
        write_u32(d, 28, s);
        report.pens_modified += 1;
        changed = true;
    }
    if brush == BS_SOLID || brush == BS_HATCHED {
        if let Some(c) = opts.colors.map_stroke(color) {
            if write_u32(d, 40, c) {
                report.colors_modified += 1;
                changed = true;
            }
        }
    }
    changed
}

fn rewrite_pen(
    rec: &mut Record,
    opts: &OptimizeOptions,
    scale: Option<f32>,
    px_per_mm: f32,
    report: &mut OptimizeReport,
) -> bool {
    // ihPen 8, LOGPEN { lopnStyle 12, lopnWidth.x 16, lopnWidth.y 20, lopnColor 24 }.
    if rec.data.len() < 28 {
        return false;
    }
    let handle = u32_at(&rec.data, 8).unwrap_or(0);
    let style = u32_at(&rec.data, 12).unwrap_or(0);
    let width = i32_at(&rec.data, 16).unwrap_or(0);
    let color = u32_at(&rec.data, 24).unwrap_or(0);
    let kind = style & PS_STYLE_MASK;

    let mut new_color = color;
    let mut changed = false;
    if let Some(c) = opts.colors.map_stroke(color) {
        new_color = c;
        report.colors_modified += 1;
        changed = true;
    }

    // LOGPEN has no type bits: width 0 is a one-pixel (cosmetic) pen,
    // anything else is geometric in logical units.
    let as_ext = if width <= 0 {
        kind
    } else {
        kind | PS_GEOMETRIC
    };
    if let Some((w, mut s)) = opts.lines.resolve(as_ext, width, color, scale, px_per_mm) {
        // `CreatePen` turns every pen wider than 1 into a solid line;
        // `ExtCreatePen` keeps the dash pattern.
        s |= PS_GEOMETRIC;
        if is_dashed(kind) {
            s = (s & !PS_ENDCAP_MASK) | PS_ENDCAP_FLAT;
        }
        rec.data = ext_pen_record(handle, s, w, new_color);
        rec.kind = EMR_EXTCREATEPEN;
        rec.size = rec.data.len() as u32;
        report.pens_modified += 1;
        report.pens_rewritten += 1;
        return true;
    }

    if changed {
        write_u32(&mut rec.data, 24, new_color);
    }
    changed
}

fn rewrite_brush(d: &mut [u8], colors: &ColorOptions, report: &mut OptimizeReport) -> bool {
    // ihBrush 8, LOGBRUSH32 { lbStyle 12, lbColor 16, lbHatch 20 }.
    if d.len() < 20 {
        return false;
    }
    let style = u32_at(d, 12).unwrap_or(BS_SOLID);
    let color = u32_at(d, 16).unwrap_or(0);
    let mapped = match style {
        // Hatch lines are strokes: white hatches vanish on white paper.
        BS_HATCHED => colors.map_stroke(color),
        BS_SOLID => colors.map_fill(color),
        _ => None,
    };
    match mapped {
        Some(c) if write_u32(d, 16, c) => {
            report.colors_modified += 1;
            true
        }
        _ => false,
    }
}

fn rewrite_stroke_color(
    d: &mut [u8],
    off: usize,
    colors: &ColorOptions,
    report: &mut OptimizeReport,
) -> bool {
    if let Some(c) = u32_at(d, off) {
        if let Some(n) = colors.map_stroke(c) {
            if write_u32(d, off, n) {
                report.colors_modified += 1;
                return true;
            }
        }
    }
    false
}

fn rewrite_bk_color(d: &mut [u8], colors: &ColorOptions, report: &mut OptimizeReport) -> bool {
    if !colors.background_white {
        return false;
    }
    let Some(c) = u32_at(d, 8) else {
        return false;
    };
    if c >> 24 == 0x01 || (c & 0x00FF_FFFF) != 0 {
        return false;
    }
    if write_u32(d, 8, (c & 0xFF00_0000) | 0x00FF_FFFF) {
        report.colors_modified += 1;
        true
    } else {
        false
    }
}

fn rewrite_palette(
    d: &mut [u8],
    entries_off: usize,
    count: usize,
    colors: &ColorOptions,
    report: &mut OptimizeReport,
) -> bool {
    if !colors.white_to_black {
        return false;
    }
    let (tr, tg, tb) = colorref_rgb(colors.target);
    let t = colors.white_threshold;
    let mut changed = false;
    for i in 0..count {
        let off = entries_off + i * 4;
        // PALETTEENTRY is { peRed, peGreen, peBlue, peFlags }.
        let Some(e) = d.get_mut(off..off + 3) else {
            break;
        };
        if e[0] >= t && e[1] >= t && e[2] >= t && (e[0], e[1], e[2]) != (tr, tg, tb) {
            e[0] = tr;
            e[1] = tg;
            e[2] = tb;
            report.colors_modified += 1;
            changed = true;
        }
    }
    changed
}

/// A minimal `EMR_EXTCREATEPEN` with a solid brush and no pattern bitmap.
fn ext_pen_record(handle: u32, style: u32, width: i32, color: u32) -> Vec<u8> {
    let mut d = vec![0u8; 52];
    write_u32(&mut d, 0, EMR_EXTCREATEPEN);
    write_u32(&mut d, 4, 52);
    write_u32(&mut d, 8, handle);
    // offBmi, cbBmi, offBits, cbBits (12..28) stay 0.
    write_u32(&mut d, 28, style);
    write_u32(&mut d, 32, width.max(1) as u32);
    write_u32(&mut d, 36, BS_SOLID);
    write_u32(&mut d, 40, color);
    // elpHatch (44) and elpNumEntries (48) stay 0.
    d
}

fn is_emf_plus_comment(data: &[u8]) -> bool {
    data.len() >= 16 && &data[12..16] == b"EMF+"
}

fn set_face_name(data: &mut [u8], off: usize, max_units: usize, name: &str) -> bool {
    let units: Vec<u16> = name
        .encode_utf16()
        .take(max_units.saturating_sub(1))
        .collect();
    let mut changed = false;
    for i in 0..max_units {
        let v = *units.get(i).unwrap_or(&0);
        if u16_at(data, off + i * 2) != Some(v) && write_u16(data, off + i * 2, v) {
            changed = true;
        }
    }
    changed
}
