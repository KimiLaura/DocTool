//! Logical-unit → reference-device scale tracking for pens.
//!
//! EMF pen widths are logical units. How wide a pen ends up on paper depends
//! on the map mode, window/viewport extents and world transform in effect
//! when the pen *draws*. This module replays those state records and reports,
//! for every pen-creating record, the scale (reference-device pixels per
//! logical unit) the pen is drawn with.

use std::collections::HashMap;

use crate::records::*;
use crate::{f32_at, i32_at, u32_at, EmfFile};

const MM_TEXT: u32 = 1;
const MM_LOMETRIC: u32 = 2;
const MM_HIMETRIC: u32 = 3;
const MM_LOENGLISH: u32 = 4;
const MM_HIENGLISH: u32 = 5;
const MM_TWIPS: u32 = 6;
const MM_ISOTROPIC: u32 = 7;
const MM_ANISOTROPIC: u32 = 8;

const MWT_IDENTITY: u32 = 1;
const MWT_LEFTMULTIPLY: u32 = 2;
const MWT_RIGHTMULTIPLY: u32 = 3;
const MWT_SET: u32 = 4;

/// Relative tolerance when deciding whether two scales are "the same".
const SCALE_TOLERANCE: f64 = 0.01;

#[derive(Clone, Copy, Debug)]
struct DcState {
    map_mode: u32,
    window: (f64, f64),
    viewport: (f64, f64),
    /// Determinant of the world transform; its square root is the average
    /// linear scale, which is what a pen width experiences.
    world_det: f64,
}

impl DcState {
    const INITIAL: DcState = DcState {
        map_mode: MM_TEXT,
        window: (1.0, 1.0),
        viewport: (1.0, 1.0),
        world_det: 1.0,
    };

    /// Reference-device pixels per logical unit.
    fn scale(&self, px_per_mm: f64) -> f64 {
        let page = match self.map_mode {
            MM_LOMETRIC => px_per_mm * 0.1,
            MM_HIMETRIC => px_per_mm * 0.01,
            MM_LOENGLISH => px_per_mm * 0.254,
            MM_HIENGLISH => px_per_mm * 0.0254,
            MM_TWIPS => px_per_mm * 25.4 / 1440.0,
            MM_ISOTROPIC | MM_ANISOTROPIC => {
                let sx = ext_ratio(self.viewport.0, self.window.0);
                let sy = ext_ratio(self.viewport.1, self.window.1);
                if self.map_mode == MM_ISOTROPIC {
                    sx.min(sy)
                } else {
                    (sx * sy).sqrt()
                }
            }
            _ => 1.0,
        };
        let world = self.world_det.abs().sqrt();
        let world = if world.is_finite() && world > 0.0 {
            world
        } else {
            1.0
        };
        let s = page * world;
        if s.is_finite() && s > 0.0 {
            s
        } else {
            1.0
        }
    }
}

fn ext_ratio(viewport: f64, window: f64) -> f64 {
    if window.abs() < 1e-9 || viewport.abs() < 1e-9 {
        1.0
    } else {
        (viewport / window).abs()
    }
}

fn xform_det(data: &[u8], off: usize) -> Option<f64> {
    let m11 = f32_at(data, off)? as f64;
    let m12 = f32_at(data, off + 4)? as f64;
    let m21 = f32_at(data, off + 8)? as f64;
    let m22 = f32_at(data, off + 12)? as f64;
    let det = m11 * m22 - m12 * m21;
    (det.is_finite() && det.abs() > 1e-12).then_some(det)
}

fn scale_ext(ext: &mut (f64, f64), data: &[u8]) {
    let (Some(xn), Some(xd), Some(yn), Some(yd)) = (
        i32_at(data, 8),
        i32_at(data, 12),
        i32_at(data, 16),
        i32_at(data, 20),
    ) else {
        return;
    };
    if xd != 0 {
        ext.0 = ext.0 * xn as f64 / xd as f64;
    }
    if yd != 0 {
        ext.1 = ext.1 * yn as f64 / yd as f64;
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= SCALE_TOLERANCE * a.abs().max(b.abs())
}

#[derive(Clone, Debug, Default)]
pub struct PenScales {
    /// Pen-creating record index → scale it draws with. `None` means the pen
    /// is used under different scales, so no single width is right for it.
    pub pens: HashMap<usize, Option<f32>>,
    /// Drawing records that use a stock pen (BLACK_PEN / WHITE_PEN), which
    /// cannot be widened by rewriting records.
    pub stock_pen_draws: usize,
    /// The single scale used by every drawing record, if there is one.
    pub uniform: Option<f32>,
    /// True when anything is drawn under a non-unit scale.
    pub transformed: bool,
}

impl PenScales {
    pub fn scale_for(&self, record_index: usize) -> Option<f32> {
        self.pens.get(&record_index).copied().flatten()
    }

    pub fn conflicting(&self) -> usize {
        self.pens.values().filter(|v| v.is_none()).count()
    }
}

/// Replay mapping state and find the scale every pen is drawn with.
pub fn analyze_pens(file: &EmfFile) -> PenScales {
    let px_per_mm = file.header.px_per_mm() as f64;
    let mut state = DcState::INITIAL;
    let mut stack: Vec<DcState> = Vec::new();
    // Live handle → index of the record that created the pen.
    let mut handles: HashMap<u32, usize> = HashMap::new();
    // Pen record → (first scale seen, conflicting).
    let mut usage: HashMap<usize, (f64, bool)> = HashMap::new();
    let mut created: Vec<(usize, f64)> = Vec::new();
    let mut current: Option<usize> = None;
    let mut current_stock: Option<u32> = Some(BLACK_PEN);
    let mut first: Option<f64> = None;
    let mut uniform = true;
    let mut out = PenScales::default();

    for (index, rec) in file.records.iter().enumerate() {
        let d = &rec.data;
        match rec.kind {
            EMR_SETMAPMODE => {
                if let Some(m) = u32_at(d, 8) {
                    state.map_mode = m;
                }
            }
            EMR_SETWINDOWEXTEX => {
                if let (Some(cx), Some(cy)) = (i32_at(d, 8), i32_at(d, 12)) {
                    state.window = (cx as f64, cy as f64);
                }
            }
            EMR_SETVIEWPORTEXTEX => {
                if let (Some(cx), Some(cy)) = (i32_at(d, 8), i32_at(d, 12)) {
                    state.viewport = (cx as f64, cy as f64);
                }
            }
            EMR_SCALEWINDOWEXTEX => scale_ext(&mut state.window, d),
            EMR_SCALEVIEWPORTEXTEX => scale_ext(&mut state.viewport, d),
            EMR_SETWORLDTRANSFORM => {
                if let Some(det) = xform_det(d, 8) {
                    state.world_det = det;
                }
            }
            EMR_MODIFYWORLDTRANSFORM => match u32_at(d, 32).unwrap_or(0) {
                MWT_IDENTITY => state.world_det = 1.0,
                MWT_LEFTMULTIPLY | MWT_RIGHTMULTIPLY => {
                    if let Some(det) = xform_det(d, 8) {
                        state.world_det *= det;
                    }
                }
                MWT_SET => {
                    if let Some(det) = xform_det(d, 8) {
                        state.world_det = det;
                    }
                }
                _ => {}
            },
            EMR_SAVEDC => stack.push(state),
            EMR_RESTOREDC => {
                let rel = i32_at(d, 8).unwrap_or(-1);
                if rel < 0 {
                    let n = rel.unsigned_abs() as usize;
                    if n <= stack.len() {
                        let keep = stack.len() - n;
                        state = stack[keep];
                        stack.truncate(keep);
                    }
                }
            }
            EMR_CREATEPEN | EMR_EXTCREATEPEN => {
                if let Some(h) = u32_at(d, 8) {
                    handles.insert(h, index);
                }
                created.push((index, state.scale(px_per_mm)));
            }
            EMR_CREATEBRUSHINDIRECT
            | EMR_CREATEMONOBRUSH
            | EMR_CREATEDIBPATTERNBRUSHPT
            | EMR_EXTCREATEFONTINDIRECTW
            | EMR_CREATEPALETTE
            | EMR_CREATECOLORSPACE
            | EMR_DELETEOBJECT => {
                if let Some(h) = u32_at(d, 8) {
                    handles.remove(&h);
                }
            }
            EMR_SELECTOBJECT => {
                if let Some(h) = u32_at(d, 8) {
                    if h & STOCK_OBJECT_FLAG != 0 {
                        let stock = h & !STOCK_OBJECT_FLAG;
                        if matches!(stock, WHITE_PEN | BLACK_PEN | NULL_PEN) {
                            current = None;
                            current_stock = Some(stock);
                        }
                    } else if let Some(&pen) = handles.get(&h) {
                        current = Some(pen);
                        current_stock = None;
                    }
                }
            }
            kind if is_stroke_record(kind) => {
                let s = state.scale(px_per_mm);
                match first {
                    None => first = Some(s),
                    Some(f) => {
                        if !close(f, s) {
                            uniform = false;
                        }
                    }
                }
                if !close(s, 1.0) {
                    out.transformed = true;
                }
                match current {
                    Some(pen) => {
                        let entry = usage.entry(pen).or_insert((s, false));
                        if !close(entry.0, s) {
                            entry.1 = true;
                        }
                    }
                    None => {
                        if current_stock != Some(NULL_PEN) {
                            out.stock_pen_draws += 1;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    for (index, created_scale) in created {
        let scale = match usage.get(&index) {
            Some(&(_, true)) => None,
            Some(&(s, false)) => Some(s as f32),
            None => Some(created_scale as f32),
        };
        out.pens.insert(index, scale);
    }
    out.uniform = if uniform {
        Some(first.unwrap_or(1.0) as f32)
    } else {
        None
    };
    out
}
