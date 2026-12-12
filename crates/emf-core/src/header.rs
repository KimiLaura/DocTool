use serde::{Deserialize, Serialize};

/// A rectangle in EMF device units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub fn area(&self) -> i64 {
        (self.width().max(0) as i64) * (self.height().max(0) as i64)
    }

    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

impl std::fmt::Display for Rect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "({}, {}, {}, {}) {}x{}",
            self.left,
            self.top,
            self.right,
            self.bottom,
            self.width(),
            self.height()
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cx: i32,
    pub cy: i32,
}

impl std::fmt::Display for Size {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.cx, self.cy)
    }
}

pub const EMF_SIGNATURE: u32 = 0x464D_4520; // " EMF"

#[derive(Debug, thiserror::Error)]
pub enum EmfError {
    #[error("EMF data too short ({0} bytes)")]
    TooShort(usize),
    #[error("invalid EMF signature 0x{0:08X}")]
    BadSignature(u32),
    #[error("invalid EMF header size {0}")]
    BadHeaderSize(u32),
    #[error("record #{index} at offset {offset} has invalid size {size}")]
    BadRecord {
        index: usize,
        offset: usize,
        size: u32,
    },
    #[error("truncated EMF: expected {expected} bytes, got {actual}")]
    Truncated { expected: usize, actual: usize },
}

/// Parsed `ENHMETAHEADER`.
#[derive(Clone, Debug)]
pub struct EmfHeader {
    pub size: u32,
    /// Bounding rectangle in reference-device pixels.
    pub bounds: Rect,
    /// Picture frame in 0.01 mm units. This is the paste size.
    pub frame: Rect,
    pub signature: u32,
    pub version: u32,
    pub bytes: u32,
    pub records: u32,
    pub handles: u16,
    pub palette_entries: u32,
    /// Reference device size in pixels.
    pub device: Size,
    /// Reference device size in millimetres.
    pub millimeters: Size,
    /// Reference device size in micrometres (header extension, optional).
    pub micrometers: Option<Size>,
    pub description: Option<String>,
    pub description_len: u32,
    pub description_offset: u32,
    /// Raw header record, including optional fields we do not model.
    pub raw: Vec<u8>,
}

impl EmfHeader {
    pub fn parse(data: &[u8]) -> Result<Self, EmfError> {
        if data.len() < 88 {
            return Err(EmfError::TooShort(data.len()));
        }
        let size = crate::u32_at(data, 4).ok_or(EmfError::TooShort(data.len()))?;
        if size < 88 || size as usize > data.len() {
            return Err(EmfError::BadHeaderSize(size));
        }
        let signature = crate::u32_at(data, 40).ok_or(EmfError::TooShort(data.len()))?;
        if signature != EMF_SIGNATURE {
            return Err(EmfError::BadSignature(signature));
        }

        let bounds = crate::rect_at(data, 8).ok_or(EmfError::TooShort(data.len()))?;
        let frame = crate::rect_at(data, 24).ok_or(EmfError::TooShort(data.len()))?;
        let version = crate::u32_at(data, 44).unwrap_or(0x0001_0000);
        let bytes = crate::u32_at(data, 48).unwrap_or(data.len() as u32);
        let records = crate::u32_at(data, 52).unwrap_or(0);
        let handles = crate::u16_at(data, 56).unwrap_or(0);
        let description_len = crate::u32_at(data, 60).unwrap_or(0);
        let description_offset = crate::u32_at(data, 64).unwrap_or(0);
        let palette_entries = crate::u32_at(data, 68).unwrap_or(0);
        let device = Size {
            cx: crate::i32_at(data, 72).unwrap_or(0),
            cy: crate::i32_at(data, 76).unwrap_or(0),
        };
        let millimeters = Size {
            cx: crate::i32_at(data, 80).unwrap_or(0),
            cy: crate::i32_at(data, 84).unwrap_or(0),
        };

        let micrometers = if size >= 108 {
            Some(Size {
                cx: crate::i32_at(data, 100).unwrap_or(0),
                cy: crate::i32_at(data, 104).unwrap_or(0),
            })
        } else {
            None
        };

        let description = if description_len > 0 {
            let start = description_offset as usize;
            (description_len as usize)
                .checked_mul(2)
                .and_then(|n| start.checked_add(n))
                .filter(|&end| end <= data.len())
                .and_then(|end| {
                    let units: Vec<u16> = data[start..end]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .take_while(|&u| u != 0)
                        .collect();
                    let s = String::from_utf16_lossy(&units);
                    (!s.is_empty()).then_some(s)
                })
        } else {
            None
        };

        Ok(Self {
            size,
            bounds,
            frame,
            signature,
            version,
            bytes,
            records,
            handles,
            palette_entries,
            device,
            millimeters,
            micrometers,
            description,
            description_len,
            description_offset,
            raw: data[..size as usize].to_vec(),
        })
    }

    /// Serialize the header. `total_bytes` and `total_records` must include
    /// the header record itself.
    pub fn to_bytes(&self, total_bytes: u32, total_records: u32) -> Vec<u8> {
        let mut out = self.raw.clone();
        if out.len() < 88 {
            out.resize(88, 0);
        }
        crate::write_u32(&mut out, 0, 1);
        crate::write_u32(&mut out, 4, self.size.max(88));
        crate::write_rect(&mut out, 8, self.bounds);
        crate::write_rect(&mut out, 24, self.frame);
        crate::write_u32(&mut out, 40, self.signature);
        crate::write_u32(&mut out, 44, self.version);
        crate::write_u32(&mut out, 48, total_bytes);
        crate::write_u32(&mut out, 52, total_records);
        crate::write_u16(&mut out, 56, self.handles);
        crate::write_u32(&mut out, 60, self.description_len);
        crate::write_u32(&mut out, 64, self.description_offset);
        crate::write_u32(&mut out, 68, self.palette_entries);
        crate::write_i32(&mut out, 72, self.device.cx);
        crate::write_i32(&mut out, 76, self.device.cy);
        crate::write_i32(&mut out, 80, self.millimeters.cx);
        crate::write_i32(&mut out, 84, self.millimeters.cy);
        if out.len() >= 108 {
            if let Some(m) = self.micrometers {
                crate::write_i32(&mut out, 100, m.cx);
                crate::write_i32(&mut out, 104, m.cy);
            }
        }
        out
    }

    /// Reference-device pixels per millimetre of the final picture.
    ///
    /// Playback maps `rclFrame` (0.01 mm) to reference-device pixels with
    /// `szlDevice / szlMillimeters`, so this is also how many logical units
    /// (under `MM_TEXT` and no world transform) one millimetre on paper is.
    /// The more precise `szlMicrometers` is used when it agrees with
    /// `szlMillimeters`.
    pub fn px_per_mm(&self) -> f32 {
        if self.device.cx > 0 {
            if let Some(um) = self.micrometers {
                if um.cx > 0 && self.millimeters.cx > 0 {
                    let from_um = um.cx as f64 / 1000.0;
                    let mm = self.millimeters.cx as f64;
                    if (from_um - mm).abs() <= mm * 0.01 + 1.0 {
                        return (self.device.cx as f64 / from_um) as f32;
                    }
                }
            }
            if self.millimeters.cx > 0 {
                return self.device.cx as f32 / self.millimeters.cx as f32;
            }
        }
        96.0 / 25.4
    }

    /// Logical units per millimetre under an identity mapping. Same as
    /// [`EmfHeader::px_per_mm`]; kept for API compatibility.
    pub fn units_per_mm(&self) -> f32 {
        self.px_per_mm()
    }

    pub fn frame_mm(&self) -> (f32, f32) {
        (
            self.frame.width() as f32 / 100.0,
            self.frame.height() as f32 / 100.0,
        )
    }

    /// Change the paste size to `width_mm` (aspect preserved) without
    /// moving or clipping the content.
    ///
    /// Changing only `rclFrame` would change *which part* of the reference
    /// device is shown, not the size the drawing is shown at. Instead the
    /// frame and the reference device's physical size (`szlMillimeters`,
    /// `szlMicrometers`) are scaled together, so the frame still covers the
    /// same device pixels and every record keeps its meaning.
    ///
    /// Returns `Ok(true)` when the header changed.
    pub fn scale_frame_to_width_mm(&mut self, width_mm: f32) -> Result<bool, String> {
        let old_w = self.frame.width();
        if old_w <= 0 || self.frame.height() <= 0 {
            return Err("EMF frame is empty; paste size left unchanged".into());
        }
        if !(width_mm.is_finite() && width_mm > 0.0) {
            return Err(format!("invalid frame width {width_mm} mm"));
        }
        if self.millimeters.cx <= 0 || self.millimeters.cy <= 0 {
            return Err(
                "reference device size (szlMillimeters) missing; paste size left unchanged".into(),
            );
        }

        let k = width_mm as f64 * 100.0 / old_w as f64;
        if (k - 1.0).abs() < 1e-4 {
            return Ok(false);
        }

        // szlMillimeters is an integer, so derive the exact per-axis factor
        // from the rounded value; the frame follows it exactly.
        let mm_cx = (self.millimeters.cx as f64 * k)
            .round()
            .clamp(1.0, i32::MAX as f64);
        let mm_cy = (self.millimeters.cy as f64 * k)
            .round()
            .clamp(1.0, i32::MAX as f64);
        let kx = mm_cx / self.millimeters.cx as f64;
        let ky = mm_cy / self.millimeters.cy as f64;
        let sx = |v: i32| (v as f64 * kx).round() as i32;
        let sy = |v: i32| (v as f64 * ky).round() as i32;

        let f = self.frame;
        self.frame = Rect::new(sx(f.left), sy(f.top), sx(f.right), sy(f.bottom));
        self.millimeters = Size {
            cx: mm_cx as i32,
            cy: mm_cy as i32,
        };
        if let Some(um) = self.micrometers {
            if um.cx > 0 && um.cy > 0 {
                self.micrometers = Some(Size {
                    cx: (um.cx as f64 * kx).round() as i32,
                    cy: (um.cy as f64 * ky).round() as i32,
                });
            }
        }
        Ok(true)
    }
}
