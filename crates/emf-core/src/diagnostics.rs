use std::collections::BTreeMap;

use serde::Serialize;

use crate::header::{Rect, Size};
use crate::mapping::analyze_pens;
use crate::records::*;
use crate::{
    ansi_string, colorref_rgb, i32_at, is_near_white, rect_at, u32_at, utf16_string,
    utf16z_from_bytes, EmfFile, Record,
};

/// Glyph-sized polyline records needed before text is reported as SHX strokes.
const STROKE_TEXT_MIN: usize = 40;
/// A polyline whose bounds fit in this fraction of the drawing counts as glyph-sized.
const GLYPH_FRACTION: f32 = 0.03;

#[derive(Clone, Debug, Serialize)]
pub struct HeaderSummary {
    pub version: String,
    pub bytes: u32,
    pub records: u32,
    pub handles: u16,
    pub bounds: Rect,
    pub frame: Rect,
    pub frame_mm: (f32, f32),
    pub device: Size,
    pub millimeters: Size,
    pub px_per_mm: f32,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecordCount {
    pub kind: u32,
    pub name: String,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct FontInfo {
    pub handle: u32,
    pub face: Option<String>,
    pub height: i32,
    pub weight: i32,
    pub quality: u8,
    pub record_index: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct TextSample {
    pub record_index: usize,
    /// Handle of the font selected when the text was drawn.
    pub font_handle: Option<u32>,
    /// Record that created that font (handles can be re-used).
    pub font_record: Option<usize>,
    pub text: String,
    pub reference: (i32, i32),
    pub chars: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TextMode {
    None,
    TrueType,
    Stroke,
    Mixed,
}

impl TextMode {
    pub fn label(self) -> &'static str {
        match self {
            TextMode::None => "none",
            TextMode::TrueType => "TrueType",
            TextMode::Stroke => "stroke (SHX-like)",
            TextMode::Mixed => "mixed",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TextSummary {
    pub text_records: usize,
    pub poly_text_records: usize,
    pub poly_records: usize,
    /// Polyline records small enough to be glyph strokes.
    pub stroke_like_records: usize,
    pub fonts: Vec<FontInfo>,
    pub samples: Vec<TextSample>,
    pub mode: TextMode,
}

#[derive(Clone, Debug, Serialize)]
pub struct PenInfo {
    pub handle: u32,
    pub width: i32,
    pub color: u32,
    pub color_hex: String,
    pub cosmetic: bool,
    pub style: u32,
    pub record_index: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct BrushInfo {
    pub handle: u32,
    pub color: u32,
    pub color_hex: String,
    pub style: u32,
    pub record_index: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RasterSummary {
    /// Records that carry a bitmap.
    pub records: usize,
    /// BitBlt-style records without a source bitmap (pattern/colour fills).
    pub pattern_fills: usize,
    pub types: Vec<String>,
    pub max_area_ratio: f32,
    pub total_area_ratio: f32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MappingSummary {
    /// Something is drawn under a non-unit logical→device scale.
    pub transformed: bool,
    /// Device pixels per logical unit, when the whole file uses one scale.
    pub uniform_scale: Option<f32>,
    /// Pens drawn under different scales (mm widths cannot apply).
    pub conflicting_pens: usize,
    /// Drawing records that use stock pens (cannot be widened).
    pub stock_pen_draws: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostics {
    pub file_bytes: usize,
    pub header: HeaderSummary,
    pub record_count: usize,
    pub record_counts: Vec<RecordCount>,
    pub text: TextSummary,
    pub pens: Vec<PenInfo>,
    pub brushes: Vec<BrushInfo>,
    pub raster: RasterSummary,
    pub mapping: MappingSummary,
    pub emf_plus_comments: usize,
    pub warnings: Vec<String>,
    pub recommendation: String,
}

fn color_hex(color: u32) -> String {
    let (r, g, b) = colorref_rgb(color);
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Record bounds as written by GDI; `(0,0,-1,-1)` or all zeros mean "none".
fn has_bounds(r: &Rect) -> bool {
    r.right >= r.left && r.bottom >= r.top && *r != Rect::default()
}

pub fn diagnose(file: &EmfFile) -> Diagnostics {
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    let mut fonts: Vec<FontInfo> = Vec::new();
    // Live handle → index into `fonts`, only while the handle names a font.
    let mut font_handles: BTreeMap<u32, usize> = BTreeMap::new();
    let mut samples: Vec<TextSample> = Vec::new();
    let mut pens: Vec<PenInfo> = Vec::new();
    let mut brushes: Vec<BrushInfo> = Vec::new();
    let mut emf_plus_comments = 0usize;
    let mut current_font: Option<usize> = None;
    let mut poly_with_bounds = 0usize;
    let mut glyph_polys = 0usize;

    let b = file.header.bounds;
    let dim = b.width().max(b.height()).max(1) as f32;
    let glyph_limit = (dim * GLYPH_FRACTION).max(2.0) as i32;

    for (index, rec) in file.records.iter().enumerate() {
        *counts.entry(rec.kind).or_insert(0) += 1;

        // A handle re-used for another object no longer names a font.
        if matches!(
            rec.kind,
            EMR_CREATEPEN
                | EMR_EXTCREATEPEN
                | EMR_CREATEBRUSHINDIRECT
                | EMR_CREATEMONOBRUSH
                | EMR_CREATEDIBPATTERNBRUSHPT
                | EMR_CREATEPALETTE
                | EMR_CREATECOLORSPACE
                | EMR_DELETEOBJECT
        ) {
            if let Some(h) = u32_at(&rec.data, 8) {
                font_handles.remove(&h);
            }
        }

        let font = current_font
            .and_then(|i| fonts.get(i))
            .map(|f| (f.handle, f.record_index));

        match rec.kind {
            EMR_EXTCREATEFONTINDIRECTW => {
                if rec.data.len() >= 104 {
                    let handle = u32_at(&rec.data, 8).unwrap_or(0);
                    font_handles.insert(handle, fonts.len());
                    fonts.push(FontInfo {
                        handle,
                        face: utf16z_from_bytes(&rec.data, 40, 32),
                        height: i32_at(&rec.data, 12).unwrap_or(0),
                        weight: i32_at(&rec.data, 28).unwrap_or(400),
                        quality: rec.data[38],
                        record_index: index,
                    });
                }
            }
            EMR_SELECTOBJECT => {
                if let Some(h) = u32_at(&rec.data, 8) {
                    if h & STOCK_OBJECT_FLAG != 0 {
                        let stock = h & !STOCK_OBJECT_FLAG;
                        if (STOCK_FONT_FIRST..=STOCK_FONT_LAST).contains(&stock) {
                            current_font = None;
                        }
                    } else if let Some(&i) = font_handles.get(&h) {
                        current_font = Some(i);
                    }
                }
            }
            EMR_EXTTEXTOUTW | EMR_EXTTEXTOUTA => {
                let wide = rec.kind == EMR_EXTTEXTOUTW;
                if let Some(sample) = text_sample(rec, index, font, wide) {
                    samples.push(sample);
                }
            }
            EMR_POLYTEXTOUTW | EMR_POLYTEXTOUTA => {
                let wide = rec.kind == EMR_POLYTEXTOUTW;
                let c_strings = u32_at(&rec.data, 36).unwrap_or(0).min(64);
                for i in 0..c_strings {
                    let base = 40 + i as usize * 40;
                    if let Some(sample) = poly_text_sample(rec, index, font, base, wide) {
                        samples.push(sample);
                    }
                }
            }
            EMR_EXTCREATEPEN => {
                if rec.data.len() >= 44 {
                    let style = u32_at(&rec.data, 28).unwrap_or(0);
                    let color = u32_at(&rec.data, 40).unwrap_or(0);
                    pens.push(PenInfo {
                        handle: u32_at(&rec.data, 8).unwrap_or(0),
                        width: u32_at(&rec.data, 32).unwrap_or(0) as i32,
                        color,
                        color_hex: color_hex(color),
                        cosmetic: (style & PS_TYPE_MASK) != PS_GEOMETRIC,
                        style,
                        record_index: index,
                    });
                }
            }
            EMR_CREATEPEN => {
                if rec.data.len() >= 28 {
                    let style = u32_at(&rec.data, 12).unwrap_or(0);
                    let width = i32_at(&rec.data, 16).unwrap_or(0);
                    let color = u32_at(&rec.data, 24).unwrap_or(0);
                    pens.push(PenInfo {
                        handle: u32_at(&rec.data, 8).unwrap_or(0),
                        width,
                        color,
                        color_hex: color_hex(color),
                        // LOGPEN: width 0 is the one-pixel pen.
                        cosmetic: width <= 0,
                        style,
                        record_index: index,
                    });
                }
            }
            EMR_CREATEBRUSHINDIRECT => {
                if rec.data.len() >= 20 {
                    let color = u32_at(&rec.data, 16).unwrap_or(0);
                    brushes.push(BrushInfo {
                        handle: u32_at(&rec.data, 8).unwrap_or(0),
                        color,
                        color_hex: color_hex(color),
                        style: u32_at(&rec.data, 12).unwrap_or(0),
                        record_index: index,
                    });
                }
            }
            EMR_GDICOMMENT => {
                if rec.data.len() >= 16 && &rec.data[12..16] == b"EMF+" {
                    emf_plus_comments += 1;
                }
            }
            k if is_poly_record(k) => {
                if let Some(r) = rect_at(&rec.data, 8) {
                    if has_bounds(&r) {
                        poly_with_bounds += 1;
                        if r.width() <= glyph_limit && r.height() <= glyph_limit {
                            glyph_polys += 1;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let raster = raster_summary(file);
    let pen_scales = analyze_pens(file);
    let mapping = MappingSummary {
        transformed: pen_scales.transformed,
        uniform_scale: pen_scales.uniform,
        conflicting_pens: pen_scales.conflicting(),
        stock_pen_draws: pen_scales.stock_pen_draws,
    };

    let text_records = counts.get(&EMR_EXTTEXTOUTA).copied().unwrap_or(0)
        + counts.get(&EMR_EXTTEXTOUTW).copied().unwrap_or(0)
        + counts.get(&EMR_SMALLTEXTOUT).copied().unwrap_or(0);
    let poly_text_records = counts.get(&EMR_POLYTEXTOUTA).copied().unwrap_or(0)
        + counts.get(&EMR_POLYTEXTOUTW).copied().unwrap_or(0);
    let poly_records = counts
        .iter()
        .filter(|(k, _)| is_poly_record(**k))
        .map(|(_, v)| *v)
        .sum::<usize>();

    // SHX text is many tiny polylines. Use record bounds when the writer
    // filled them in; otherwise fall back to a plain count.
    let stroke_like_records = if poly_records == 0 {
        0
    } else if poly_with_bounds * 2 >= poly_records {
        glyph_polys
    } else if poly_records > 200 {
        poly_records
    } else {
        0
    };
    let has_text = text_records + poly_text_records > 0;
    let stroke_text = stroke_like_records >= STROKE_TEXT_MIN;
    let mode = match (has_text, stroke_text) {
        (true, true) => TextMode::Mixed,
        (true, false) => TextMode::TrueType,
        (false, true) => TextMode::Stroke,
        (false, false) => TextMode::None,
    };

    let mut warnings = Vec::new();
    if raster.max_area_ratio > 0.5 {
        warnings.push(format!(
            "位图覆盖率 {:.0}%：EMF 主体是位图，后处理无法恢复矢量清晰度。建议从 AutoCAD 重新出图。",
            raster.max_area_ratio * 100.0
        ));
    }
    if pens.iter().any(|p| p.cosmetic) {
        warnings.push(
            "存在 1px cosmetic pen：放大后会变细、发虚或断线，建议启用线宽增强（min_line_mm）。"
                .to_string(),
        );
    }
    if matches!(mode, TextMode::Stroke | TextMode::Mixed) {
        warnings.push(format!(
            "检测到 {stroke_like_records} 条字形大小的笔画记录：SHX 文字很可能被导出为折线，文字粗细需要按线宽处理。"
        ));
    }
    if !has_text && poly_records == 0 {
        warnings.push("未发现文本或折线记录，可能不是 CAD 图形。".to_string());
    }
    if emf_plus_comments > 0 {
        warnings.push(format!(
            "包含 {emf_plus_comments} 个 EMF+ 注释；部分 Office 版本只画 EMF+ 部分，GDI 改写可能无效，可尝试 --strip-emf-plus。"
        ));
    }
    if file.header.frame.width() <= 0 || file.header.bounds.width() <= 0 {
        warnings.push("EMF 的 bounds/frame 异常，粘贴尺寸可能不正确。".to_string());
    }
    if file.header.millimeters.cx <= 0 || file.header.millimeters.cy <= 0 {
        warnings
            .push("参考设备尺寸（szlMillimeters）缺失，无法按毫米设置线宽和粘贴尺寸。".to_string());
    }
    if mapping.conflicting_pens > 0 {
        warnings.push(format!(
            "有 {} 支画笔在不同坐标变换下使用，毫米线宽对它们无效，只能用 line_scale 按倍数加粗。",
            mapping.conflicting_pens
        ));
    }
    if mapping.stock_pen_draws > 0 {
        warnings.push(format!(
            "有 {} 条图元使用系统默认画笔（stock pen），无法通过改写记录加粗。",
            mapping.stock_pen_draws
        ));
    }

    let recommendation = if raster.max_area_ratio > 0.5 {
        "位图型 EMF：后处理救不回来。请从 AutoCAD 重新出图（关闭硬件加速，或用 WMF/EMF 打印），再复制。"
            .to_string()
    } else if matches!(mode, TextMode::TrueType) {
        "文字是 TrueType 字体：用 --text-weight 600/700 直接加粗，效果最明显。".to_string()
    } else if matches!(mode, TextMode::Mixed) {
        "同时存在 TrueType 和笔画文字：先试 --text-weight 600；若部分文字仍细，再加 --min-line-mm 0.25（或 --line-scale 1.3）。"
            .to_string()
    } else if matches!(mode, TextMode::Stroke) {
        "未发现 TrueType 文字，文字很可能是 SHX 笔画：用 --min-line-mm 0.25 让笔画变粗；画笔在不同变换下使用时改用 --line-scale 1.5。"
            .to_string()
    } else {
        "未检测到文字记录。".to_string()
    };

    let record_counts = counts
        .into_iter()
        .map(|(kind, count)| RecordCount {
            kind,
            name: record_name(kind).to_string(),
            count,
        })
        .collect();

    Diagnostics {
        file_bytes: file.header.bytes as usize,
        header: HeaderSummary {
            version: format!(
                "{}.{}",
                file.header.version >> 16,
                file.header.version & 0xFFFF
            ),
            bytes: file.header.bytes,
            records: file.header.records,
            handles: file.header.handles,
            bounds: file.header.bounds,
            frame: file.header.frame,
            frame_mm: file.header.frame_mm(),
            device: file.header.device,
            millimeters: file.header.millimeters,
            px_per_mm: file.header.px_per_mm(),
            description: file.header.description.clone(),
        },
        record_count: file.records.len() + 1,
        record_counts,
        text: TextSummary {
            text_records,
            poly_text_records,
            poly_records,
            stroke_like_records,
            fonts,
            samples,
            mode,
        },
        pens,
        brushes,
        raster,
        mapping,
        emf_plus_comments,
        warnings,
        recommendation,
    }
}

fn text_sample(
    rec: &Record,
    index: usize,
    font: Option<(u32, usize)>,
    wide: bool,
) -> Option<TextSample> {
    // rclBounds, iGraphicsMode, exScale, eyScale, then EMRTEXT at 36.
    if rec.data.len() < 76 {
        return None;
    }
    let chars = u32_at(&rec.data, 44)?;
    let off = u32_at(&rec.data, 48)? as usize;
    let text = if wide {
        utf16_string(&rec.data, off, chars as usize)
    } else {
        ansi_string(&rec.data, off, chars as usize)
    }?;
    Some(TextSample {
        record_index: index,
        font_handle: font.map(|f| f.0),
        font_record: font.map(|f| f.1),
        text: truncate(&text, 80),
        reference: (
            i32_at(&rec.data, 36).unwrap_or(0),
            i32_at(&rec.data, 40).unwrap_or(0),
        ),
        chars,
    })
}

fn poly_text_sample(
    rec: &Record,
    index: usize,
    font: Option<(u32, usize)>,
    base: usize,
    wide: bool,
) -> Option<TextSample> {
    let chars = u32_at(&rec.data, base + 8)?;
    let off = u32_at(&rec.data, base + 12)? as usize;
    let text = if wide {
        utf16_string(&rec.data, off, chars as usize)
    } else {
        ansi_string(&rec.data, off, chars as usize)
    }?;
    Some(TextSample {
        record_index: index,
        font_handle: font.map(|f| f.0),
        font_record: font.map(|f| f.1),
        text: truncate(&text, 80),
        reference: (
            i32_at(&rec.data, base).unwrap_or(0),
            i32_at(&rec.data, base + 4).unwrap_or(0),
        ),
        chars,
    })
}

/// BitBlt-family records without a source bitmap only fill with a brush.
fn is_pattern_blt(rec: &Record) -> bool {
    matches!(rec.kind, EMR_BITBLT | EMR_STRETCHBLT | EMR_MASKBLT)
        && u32_at(&rec.data, 96).unwrap_or(0) == 0
}

/// Area covered by a raster record, in the same device units as the header
/// bounds. Uses the record's own `rclBounds`; falls back to the destination
/// size (logical units) when the writer left the bounds empty.
fn raster_area(rec: &Record) -> i64 {
    if let Some(r) = rect_at(&rec.data, 8) {
        if has_bounds(&r) && !r.is_empty() {
            return r.area();
        }
    }
    raster_dest_area(rec).unwrap_or(0)
}

fn raster_dest_area(rec: &Record) -> Option<i64> {
    let (cx_off, cy_off) = match rec.kind {
        EMR_STRETCHDIBITS => (72, 76),
        EMR_BITBLT | EMR_STRETCHBLT | EMR_MASKBLT => (32, 36),
        EMR_SETDIBITSTODEVICE => (40, 44),
        _ => return None,
    };
    let cx = i32_at(&rec.data, cx_off)?;
    let cy = i32_at(&rec.data, cy_off)?;
    Some((cx.max(0) as i64) * (cy.max(0) as i64))
}

/// Bitmap coverage of the picture.
pub fn raster_summary(file: &EmfFile) -> RasterSummary {
    let bounds_area = file.header.bounds.area().max(1) as f32;
    let mut summary = RasterSummary::default();
    let mut total = 0.0f32;
    for rec in &file.records {
        if !is_raster_record(rec.kind) {
            continue;
        }
        if is_pattern_blt(rec) {
            summary.pattern_fills += 1;
            continue;
        }
        summary.records += 1;
        let name = record_name(rec.kind).to_string();
        if !summary.types.contains(&name) {
            summary.types.push(name);
        }
        let ratio = (raster_area(rec) as f32 / bounds_area).clamp(0.0, 1.0);
        summary.max_area_ratio = summary.max_area_ratio.max(ratio);
        total += ratio;
    }
    summary.total_area_ratio = total.min(1.0);
    summary
}

/// Is the EMF mostly a bitmap (so rewriting cannot make it sharper)?
pub fn is_mostly_raster(file: &EmfFile) -> bool {
    raster_summary(file).max_area_ratio > 0.5
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

impl Diagnostics {
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let h = &self.header;
        out.push_str(&format!(
            "EMF v{}  {} bytes  {} records  {} handles\n",
            h.version, h.bytes, h.records, h.handles
        ));
        out.push_str(&format!(
            "bounds: {}   frame: {} ({:.1} x {:.1} mm)\n",
            h.bounds, h.frame, h.frame_mm.0, h.frame_mm.1
        ));
        out.push_str(&format!(
            "reference device: {} px / {} mm  ({:.3} px/mm)\n",
            h.device, h.millimeters, h.px_per_mm
        ));
        if let Some(d) = &h.description {
            out.push_str(&format!("description: {d}\n"));
        }

        out.push_str("\n-- text --\n");
        out.push_str(&format!(
            "mode: {}  text records: {}  poly-text: {}  poly/stroke records: {}  glyph-sized: {}\n",
            self.text.mode.label(),
            self.text.text_records,
            self.text.poly_text_records,
            self.text.poly_records,
            self.text.stroke_like_records
        ));
        for f in &self.text.fonts {
            out.push_str(&format!(
                "  font #{:<3} face={:<20} height={:<6} weight={:<4} quality={}  (record #{})\n",
                f.handle,
                f.face.as_deref().unwrap_or("<none>"),
                f.height,
                f.weight,
                f.quality,
                f.record_index
            ));
        }
        for s in self.text.samples.iter().take(20) {
            let font = match s.font_handle {
                Some(h) => format!("#{h}"),
                None => "-".to_string(),
            };
            out.push_str(&format!(
                "  text  @({}, {}) chars={} font={} \"{}\"\n",
                s.reference.0, s.reference.1, s.chars, font, s.text
            ));
        }
        if self.text.samples.len() > 20 {
            out.push_str(&format!(
                "  ... {} more text samples\n",
                self.text.samples.len() - 20
            ));
        }

        out.push_str("\n-- pens --\n");
        for p in &self.pens {
            out.push_str(&format!(
                "  pen #{:<3} width={:<4} color={}  {:<10} style=0x{:08X}  (record #{})\n",
                p.handle,
                p.width,
                p.color_hex,
                if p.cosmetic { "cosmetic" } else { "geometric" },
                p.style,
                p.record_index
            ));
        }
        if self.pens.is_empty() {
            out.push_str("  (none; stock pens may be in use)\n");
        }

        out.push_str("\n-- brushes --\n");
        for b in &self.brushes {
            out.push_str(&format!(
                "  brush #{:<3} color={} style={}  (record #{})\n",
                b.handle, b.color_hex, b.style, b.record_index
            ));
        }

        out.push_str("\n-- mapping --\n");
        let m = &self.mapping;
        let transform = match (m.transformed, m.uniform_scale) {
            (false, _) => "none (1 logical unit = 1 device px)".to_string(),
            (true, Some(s)) => format!("uniform, {s:.4} device px per logical unit"),
            (true, None) => "mixed (differs between drawing records)".to_string(),
        };
        out.push_str(&format!("transform: {transform}\n"));
        out.push_str(&format!(
            "pens under mixed transforms: {}  stock-pen draws: {}\n",
            m.conflicting_pens, m.stock_pen_draws
        ));

        out.push_str("\n-- raster --\n");
        out.push_str(&format!(
            "records: {}  pattern fills: {}  max coverage: {:.1}%  total coverage: {:.1}%\n",
            self.raster.records,
            self.raster.pattern_fills,
            self.raster.max_area_ratio * 100.0,
            self.raster.total_area_ratio * 100.0
        ));
        if self.emf_plus_comments > 0 {
            out.push_str(&format!("EMF+ comments: {}\n", self.emf_plus_comments));
        }

        out.push_str("\n-- record histogram --\n");
        for r in &self.record_counts {
            out.push_str(&format!("  {:<28} {:>6}\n", r.name, r.count));
        }

        if !self.warnings.is_empty() {
            out.push_str("\n-- warnings --\n");
            for w in &self.warnings {
                out.push_str(&format!("  ! {w}\n"));
            }
        }

        out.push_str(&format!(
            "\n-- recommendation --\n  {}\n",
            self.recommendation
        ));
        out
    }
}

/// Detect whether a pen is near-white, useful for reporting only.
pub fn pen_is_white(pen: &PenInfo, threshold: u8) -> bool {
    is_near_white(pen.color, threshold)
}
