use emf_core::records::*;
use emf_core::{
    diagnose, is_mostly_raster, optimize, parse_hex_color, rgb_colorref, ColorOptions, EmfFile,
    FrameOptions, LineOptions, OptimizeOptions, Record, TextMode, TextOptions, EMF_SIGNATURE,
};

// ---------------------------------------------------------------- builders

fn put_u32(v: &mut [u8], off: usize, x: u32) {
    v[off..off + 4].copy_from_slice(&x.to_le_bytes());
}

fn put_i32(v: &mut [u8], off: usize, x: i32) {
    put_u32(v, off, x as u32);
}

fn put_i16(v: &mut [u8], off: usize, x: i16) {
    v[off..off + 2].copy_from_slice(&x.to_le_bytes());
}

fn rec(kind: u32, size: usize) -> Vec<u8> {
    let mut r = vec![0u8; size];
    put_u32(&mut r, 0, kind);
    put_u32(&mut r, 4, size as u32);
    r
}

struct Hdr {
    bounds: [i32; 4],
    frame: [i32; 4],
    device: (i32, i32),
    mm: (i32, i32),
}

/// 400x300 px drawing, 60x45 mm frame, 3840x2160 px / 597x335 mm screen.
const HDR: Hdr = Hdr {
    bounds: [0, 0, 400, 300],
    frame: [0, 0, 6000, 4500],
    device: (3840, 2160),
    mm: (597, 335),
};

fn header(h: &Hdr) -> Vec<u8> {
    let mut v = rec(EMR_HEADER, 108);
    for i in 0..4 {
        put_i32(&mut v, 8 + i * 4, h.bounds[i]);
        put_i32(&mut v, 24 + i * 4, h.frame[i]);
    }
    put_u32(&mut v, 40, EMF_SIGNATURE);
    put_u32(&mut v, 44, 0x0001_0000);
    v[56..58].copy_from_slice(&1u16.to_le_bytes());
    put_i32(&mut v, 72, h.device.0);
    put_i32(&mut v, 76, h.device.1);
    put_i32(&mut v, 80, h.mm.0);
    put_i32(&mut v, 84, h.mm.1);
    v
}

fn eof() -> Vec<u8> {
    rec(EMR_EOF, 20)
}

/// Header + records + EOF, with consistent nBytes / nRecords.
fn build_with(h: &Hdr, records: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = header(h);
    let mut body = Vec::new();
    let count = records.len() + 2;
    for r in records {
        body.extend_from_slice(&r);
    }
    body.extend_from_slice(&eof());
    let total = out.len() + body.len();
    put_u32(&mut out, 48, total as u32);
    put_u32(&mut out, 52, count as u32);
    out.extend_from_slice(&body);
    out
}

fn build(records: Vec<Vec<u8>>) -> Vec<u8> {
    build_with(&HDR, records)
}

fn font(handle: u32, weight: i32) -> Vec<u8> {
    let mut r = rec(EMR_EXTCREATEFONTINDIRECTW, 104);
    put_u32(&mut r, 8, handle);
    put_i32(&mut r, 12, -32);
    put_i32(&mut r, 28, weight);
    for (i, u) in "Arial".encode_utf16().enumerate() {
        r[40 + i * 2..42 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    r
}

fn ext_pen(handle: u32, style: u32, width: u32, color: u32) -> Vec<u8> {
    let mut r = rec(EMR_EXTCREATEPEN, 52);
    put_u32(&mut r, 8, handle);
    put_u32(&mut r, 28, style);
    put_u32(&mut r, 32, width);
    put_u32(&mut r, 36, BS_SOLID);
    put_u32(&mut r, 40, color);
    r
}

fn pen(handle: u32, style: u32, width: i32, color: u32) -> Vec<u8> {
    let mut r = rec(EMR_CREATEPEN, 28);
    put_u32(&mut r, 8, handle);
    put_u32(&mut r, 12, style);
    put_i32(&mut r, 16, width);
    put_u32(&mut r, 24, color);
    r
}

fn select(handle: u32) -> Vec<u8> {
    let mut r = rec(EMR_SELECTOBJECT, 12);
    put_u32(&mut r, 8, handle);
    r
}

fn delete(handle: u32) -> Vec<u8> {
    let mut r = rec(EMR_DELETEOBJECT, 12);
    put_u32(&mut r, 8, handle);
    r
}

fn map_mode(mode: u32) -> Vec<u8> {
    let mut r = rec(EMR_SETMAPMODE, 12);
    put_u32(&mut r, 8, mode);
    r
}

fn extent(kind: u32, cx: i32, cy: i32) -> Vec<u8> {
    let mut r = rec(kind, 16);
    put_i32(&mut r, 8, cx);
    put_i32(&mut r, 12, cy);
    r
}

fn polyline16(b: [i32; 4]) -> Vec<u8> {
    let mut r = rec(EMR_POLYLINE16, 36);
    for (i, v) in b.iter().enumerate() {
        put_i32(&mut r, 8 + i * 4, *v);
    }
    put_u32(&mut r, 24, 2);
    put_i16(&mut r, 28, b[0] as i16);
    put_i16(&mut r, 30, b[1] as i16);
    put_i16(&mut r, 32, b[2] as i16);
    put_i16(&mut r, 34, b[3] as i16);
    r
}

fn text(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let size = 76 + (units.len() * 2).div_ceil(4) * 4;
    let mut r = rec(EMR_EXTTEXTOUTW, size);
    put_u32(&mut r, 44, units.len() as u32);
    put_u32(&mut r, 48, 76);
    for (i, u) in units.iter().enumerate() {
        r[76 + i * 2..78 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    r
}

fn text_color(c: u32) -> Vec<u8> {
    let mut r = rec(EMR_SETTEXTCOLOR, 12);
    put_u32(&mut r, 8, c);
    r
}

fn bitblt_pattern(b: [i32; 4]) -> Vec<u8> {
    let mut r = rec(EMR_BITBLT, 100);
    for (i, v) in b.iter().enumerate() {
        put_i32(&mut r, 8 + i * 4, *v);
    }
    put_i32(&mut r, 32, b[2] - b[0]);
    put_i32(&mut r, 36, b[3] - b[1]);
    // cbBitsSrc (96) = 0: no source bitmap.
    r
}

fn stretchdibits(b: [i32; 4]) -> Vec<u8> {
    let mut r = rec(EMR_STRETCHDIBITS, 80);
    for (i, v) in b.iter().enumerate() {
        put_i32(&mut r, 8 + i * 4, *v);
    }
    put_i32(&mut r, 72, b[2] - b[0]);
    put_i32(&mut r, 76, b[3] - b[1]);
    r
}

fn emf_plus_comment() -> Vec<u8> {
    let mut r = rec(EMR_GDICOMMENT, 20);
    put_u32(&mut r, 8, 8);
    r[12..16].copy_from_slice(b"EMF+");
    r
}

fn palette_entries(entries: &[[u8; 4]]) -> Vec<u8> {
    let mut r = rec(EMR_SETPALETTEENTRIES, 20 + entries.len() * 4);
    put_u32(&mut r, 8, 1);
    put_u32(&mut r, 16, entries.len() as u32);
    for (i, e) in entries.iter().enumerate() {
        r[20 + i * 4..24 + i * 4].copy_from_slice(e);
    }
    r
}

fn u32_of(r: &Record, off: usize) -> u32 {
    u32::from_le_bytes(r.data[off..off + 4].try_into().unwrap())
}

fn lines(l: LineOptions) -> OptimizeOptions {
    OptimizeOptions {
        lines: l,
        ..Default::default()
    }
}

fn min_mm(mm: f32) -> LineOptions {
    LineOptions {
        min_mm: mm,
        ..Default::default()
    }
}

const PX_PER_MM: f32 = 3840.0 / 597.0;

// ------------------------------------------------------------------ parsing

#[test]
fn parses_and_roundtrips() {
    let data = build(vec![font(1, 400)]);
    let file = EmfFile::parse(&data).unwrap();
    assert_eq!(file.records.len(), 2);
    assert_eq!(file.header.bytes, data.len() as u32);

    let again = file.to_bytes();
    assert_eq!(data, again);

    let reparsed = EmfFile::parse(&again).unwrap();
    assert_eq!(reparsed.header.bounds, file.header.bounds);
    assert_eq!(reparsed.header.records, 3);
}

/// Mutated and truncated input must never panic anywhere in the pipeline.
#[test]
fn garbage_input_never_panics() {
    let base = build(vec![
        font(1, 400),
        select(1),
        text("abc"),
        pen(2, PS_DASH, 0, 0x00FF_FFFF),
        ext_pen(3, PS_SOLID, 1, 0),
        select(3),
        map_mode(8),
        extent(EMR_SETWINDOWEXTEX, 10, 10),
        polyline16([1, 1, 5, 5]),
        palette_entries(&[[255, 255, 255, 0]]),
        bitblt_pattern([0, 0, 10, 10]),
    ]);
    let opts = OptimizeOptions {
        text: TextOptions {
            weight: Some(700),
            face: Some("SimSun".into()),
            ..Default::default()
        },
        lines: LineOptions {
            scale: 1.5,
            min_mm: 0.2,
            max_mm: 0.6,
            force_geometric: true,
            by_color: vec![(0xFF, 0.3)],
        },
        colors: ColorOptions {
            monochrome: true,
            white_brushes: true,
            ..Default::default()
        },
        frame: FrameOptions {
            width_mm: Some(160.0),
        },
        strip_emf_plus: true,
    };

    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..3000 {
        let mut data = base.clone();
        let flips = 1 + (next() % 8) as usize;
        for _ in 0..flips {
            let pos = (next() as usize) % data.len();
            data[pos] = next() as u8;
        }
        if next() % 4 == 0 {
            let len = (next() as usize) % data.len();
            data.truncate(len);
        }
        if let Ok(mut file) = EmfFile::parse(&data) {
            let _ = diagnose(&file).to_text();
            let _ = optimize(&mut file, &opts);
            let _ = EmfFile::parse(&file.to_bytes());
        }
    }
}

#[test]
fn hex_colors() {
    assert_eq!(parse_hex_color("#FF0000"), Some(0x0000_00FF));
    assert_eq!(parse_hex_color("00ff00"), Some(0x0000_FF00));
    assert_eq!(parse_hex_color(" 0000FF "), Some(0x00FF_0000));
    assert_eq!(parse_hex_color("12345"), None);
    assert_eq!(parse_hex_color("GG0000"), None);
}

// ------------------------------------------------------------- diagnostics

#[test]
fn diagnostics_detect_truetype_text() {
    let data = build(vec![font(1, 400), select(1), text("Hello")]);
    let file = EmfFile::parse(&data).unwrap();
    let diag = diagnose(&file);
    assert_eq!(diag.text.mode, TextMode::TrueType);
    assert_eq!(diag.text.text_records, 1);
    assert_eq!(diag.text.fonts.len(), 1);
    assert_eq!(diag.text.samples[0].text, "Hello");
    assert_eq!(diag.text.samples[0].font_handle, Some(1));
}

#[test]
fn reused_handle_is_not_mistaken_for_a_font() {
    // Font 1 and font 2 exist, font 2 is selected; handle 1 is then deleted
    // and re-used for a pen. Selecting that pen must not switch the font.
    let data = build(vec![
        font(1, 400),
        font(2, 700),
        select(2),
        delete(1),
        ext_pen(1, PS_SOLID, 1, 0),
        select(1),
        text("x"),
    ]);
    let diag = diagnose(&EmfFile::parse(&data).unwrap());
    assert_eq!(diag.text.samples[0].font_handle, Some(2));
    assert_eq!(diag.text.samples[0].font_record, Some(1));
}

#[test]
fn many_tiny_polylines_are_stroke_text() {
    let strokes: Vec<Vec<u8>> = (0..60)
        .map(|i| polyline16([i * 5, 10, i * 5 + 4, 18]))
        .collect();
    let diag = diagnose(&EmfFile::parse(&build(strokes)).unwrap());
    assert_eq!(diag.text.mode, TextMode::Stroke);
    assert_eq!(diag.text.stroke_like_records, 60);

    // Long geometry lines are not text.
    let geometry: Vec<Vec<u8>> = (0..60).map(|_| polyline16([0, 0, 390, 290])).collect();
    let diag = diagnose(&EmfFile::parse(&build(geometry)).unwrap());
    assert_eq!(diag.text.mode, TextMode::None);
}

#[test]
fn pattern_blt_is_not_a_bitmap() {
    let file = EmfFile::parse(&build(vec![bitblt_pattern([0, 0, 400, 300])])).unwrap();
    assert!(!is_mostly_raster(&file));
    let diag = diagnose(&file);
    assert_eq!(diag.raster.records, 0);
    assert_eq!(diag.raster.pattern_fills, 1);

    let file = EmfFile::parse(&build(vec![stretchdibits([0, 0, 400, 300])])).unwrap();
    assert!(is_mostly_raster(&file));
}

// ------------------------------------------------------------------- frame

#[test]
fn frame_scaling_keeps_content_mapping() {
    let mut file = EmfFile::parse(&build(vec![])).unwrap();
    let before = file.header.clone();
    let opts = OptimizeOptions {
        frame: FrameOptions {
            width_mm: Some(160.0),
        },
        ..Default::default()
    };
    let report = optimize(&mut file, &opts);
    assert!(report.changed);

    let h = &file.header;
    assert_eq!(h.frame.left, 0);
    assert_eq!(h.frame.top, 0);
    assert_eq!(h.frame.width(), 16000);

    // The frame must cover the same reference-device pixels as before,
    // otherwise content shrinks into a corner or gets clipped.
    let px = |w: i32, dev: i32, mm: i32| w as f64 / 100.0 * dev as f64 / mm as f64;
    let bx = px(
        before.frame.width(),
        before.device.cx,
        before.millimeters.cx,
    );
    let ax = px(h.frame.width(), h.device.cx, h.millimeters.cx);
    let by = px(
        before.frame.height(),
        before.device.cy,
        before.millimeters.cy,
    );
    let ay = px(h.frame.height(), h.device.cy, h.millimeters.cy);
    assert!((bx - ax).abs() < 0.5, "x: {bx} vs {ax}");
    assert!((by - ay).abs() < 0.5, "y: {by} vs {ay}");
    // Bounds are device pixels and must not move.
    assert_eq!(h.bounds, before.bounds);
}

#[test]
fn min_line_mm_uses_final_paste_size() {
    // 60 mm → 160 mm: one paper millimetre is now 3840/1592 ≈ 2.41 px.
    let data = build(vec![ext_pen(1, PS_GEOMETRIC, 2, 0)]);
    let mut file = EmfFile::parse(&data).unwrap();
    let opts = OptimizeOptions {
        lines: min_mm(2.0),
        frame: FrameOptions {
            width_mm: Some(160.0),
        },
        ..Default::default()
    };
    optimize(&mut file, &opts);
    assert_eq!(u32_of(&file.records[0], 32), 5);
}

// -------------------------------------------------------------------- pens

#[test]
fn optimize_rewrites_weight_and_pen() {
    let data = build(vec![font(1, 400), ext_pen(2, PS_SOLID, 0, 0x00FF_FFFF)]);
    let mut file = EmfFile::parse(&data).unwrap();

    let opts = OptimizeOptions {
        text: TextOptions {
            weight: Some(700),
            ..Default::default()
        },
        lines: LineOptions {
            min_mm: 0.2,
            force_geometric: true,
            ..Default::default()
        },
        colors: ColorOptions::default(),
        frame: FrameOptions {
            width_mm: Some(160.0),
        },
        strip_emf_plus: false,
    };

    let report = optimize(&mut file, &opts);
    assert!(report.changed);
    assert_eq!(report.fonts_modified, 1);
    assert_eq!(report.pens_modified, 1);
    assert_eq!(report.colors_modified, 1);

    let reparsed = EmfFile::parse(&file.to_bytes()).unwrap();
    assert_eq!(&reparsed.records[0].data[28..32], &700i32.to_le_bytes());
    let pen = &reparsed.records[1];
    assert_eq!(u32_of(pen, 28) & PS_TYPE_MASK, PS_GEOMETRIC);
    assert!(u32_of(pen, 32) >= 1);
    assert_eq!(u32_of(pen, 40), 0);
    assert_eq!(reparsed.header.frame.width(), 16000);
}

#[test]
fn text_weight_is_a_minimum() {
    let data = build(vec![font(1, 700), font(2, 400), font(3, 0)]);
    let mut file = EmfFile::parse(&data).unwrap();
    let opts = OptimizeOptions {
        text: TextOptions {
            weight: Some(600),
            ..Default::default()
        },
        ..Default::default()
    };
    let report = optimize(&mut file, &opts);
    assert_eq!(report.fonts_modified, 2);
    assert_eq!(&file.records[0].data[28..32], &700i32.to_le_bytes());
    assert_eq!(&file.records[1].data[28..32], &600i32.to_le_bytes());
    assert_eq!(&file.records[2].data[28..32], &600i32.to_le_bytes());
}

#[test]
fn null_pen_is_left_alone() {
    let mut file = EmfFile::parse(&build(vec![ext_pen(1, PS_NULL, 1, 0)])).unwrap();
    let report = optimize(&mut file, &lines(min_mm(0.5)));
    assert_eq!(report.pens_modified, 0);
    assert_eq!(u32_of(&file.records[0], 28), PS_NULL);
}

#[test]
fn widened_cosmetic_pen_becomes_geometric() {
    // A cosmetic EXTCREATEPEN has width 1; widening it while keeping the
    // cosmetic bit makes ExtCreatePen fail at playback.
    let mut file = EmfFile::parse(&build(vec![ext_pen(1, PS_SOLID, 1, 0)])).unwrap();
    let report = optimize(&mut file, &lines(min_mm(0.3)));
    assert_eq!(report.pens_modified, 1);
    assert_eq!(u32_of(&file.records[0], 28), PS_GEOMETRIC);
    let expected = (0.3 * PX_PER_MM).round() as u32;
    assert_eq!(u32_of(&file.records[0], 32), expected);
}

#[test]
fn alternate_pen_becomes_geometric_dot() {
    let mut file = EmfFile::parse(&build(vec![ext_pen(1, PS_ALTERNATE, 1, 0)])).unwrap();
    optimize(&mut file, &lines(min_mm(0.3)));
    assert_eq!(
        u32_of(&file.records[0], 28),
        PS_GEOMETRIC | PS_ENDCAP_FLAT | PS_DOT
    );
}

#[test]
fn thin_cosmetic_pen_stays_cosmetic() {
    // 0.1 mm is less than a device pixel here: nothing to do.
    let mut file = EmfFile::parse(&build(vec![ext_pen(1, PS_SOLID, 1, 0)])).unwrap();
    let report = optimize(&mut file, &lines(min_mm(0.1)));
    assert_eq!(report.pens_modified, 0);
}

#[test]
fn dashed_create_pen_is_rewritten_as_ext_pen() {
    let data = build(vec![pen(3, PS_DASH, 0, 0x0000_00FF)]);
    let mut file = EmfFile::parse(&data).unwrap();
    let report = optimize(&mut file, &lines(min_mm(0.3)));
    assert_eq!(report.pens_rewritten, 1);

    let reparsed = EmfFile::parse(&file.to_bytes()).unwrap();
    let r = &reparsed.records[0];
    assert_eq!(r.kind, EMR_EXTCREATEPEN);
    assert_eq!(r.data.len(), 52);
    assert_eq!(u32_of(r, 8), 3);
    assert_eq!(u32_of(r, 28), PS_GEOMETRIC | PS_ENDCAP_FLAT | PS_DASH);
    assert_eq!(u32_of(r, 32), (0.3 * PX_PER_MM).round() as u32);
    assert_eq!(u32_of(r, 40), 0x0000_00FF);
}

#[test]
fn mm_widths_follow_a_uniform_transform() {
    // MM_ANISOTROPIC, 1000 logical units → 100 device px: 0.1 px per unit.
    let data = build(vec![
        map_mode(8),
        extent(EMR_SETWINDOWEXTEX, 1000, 1000),
        extent(EMR_SETVIEWPORTEXTEX, 100, 100),
        ext_pen(1, PS_GEOMETRIC, 10, 0),
        select(1),
        polyline16([0, 0, 100, 100]),
    ]);
    let mut file = EmfFile::parse(&data).unwrap();
    let report = optimize(&mut file, &lines(min_mm(1.0)));
    assert_eq!(report.pens_skipped, 0);
    let expected = (PX_PER_MM / 0.1).round() as u32;
    assert_eq!(u32_of(&file.records[3], 32), expected);
}

#[test]
fn pen_used_under_mixed_transforms_is_skipped() {
    let data = build(vec![
        ext_pen(1, PS_GEOMETRIC, 10, 0),
        select(1),
        polyline16([0, 0, 100, 100]),
        map_mode(8),
        extent(EMR_SETWINDOWEXTEX, 1000, 1000),
        extent(EMR_SETVIEWPORTEXTEX, 100, 100),
        polyline16([0, 0, 100, 100]),
    ]);
    let mut file = EmfFile::parse(&data).unwrap();
    let report = optimize(&mut file, &lines(min_mm(1.0)));
    assert_eq!(report.pens_skipped, 1);
    assert_eq!(u32_of(&file.records[0], 32), 10);
    assert!(!report.notes.is_empty());
}

#[test]
fn per_color_line_widths() {
    let red = rgb_colorref(255, 0, 0);
    let green = rgb_colorref(0, 255, 0);
    let data = build(vec![
        ext_pen(1, PS_GEOMETRIC, 1, red),
        ext_pen(2, PS_GEOMETRIC, 1, green),
    ]);
    let mut file = EmfFile::parse(&data).unwrap();
    let report = optimize(
        &mut file,
        &lines(LineOptions {
            by_color: vec![(red, 1.0)],
            ..Default::default()
        }),
    );
    assert_eq!(report.pens_modified, 1);
    assert_eq!(u32_of(&file.records[0], 32), PX_PER_MM.round() as u32);
    assert_eq!(u32_of(&file.records[1], 32), 1);
}

// ------------------------------------------------------------------ colours

#[test]
fn monochrome_maps_text_and_pens() {
    let data = build(vec![
        text_color(rgb_colorref(255, 0, 0)),
        ext_pen(1, PS_SOLID, 1, rgb_colorref(0, 255, 0)),
    ]);
    let mut file = EmfFile::parse(&data).unwrap();
    let opts = OptimizeOptions {
        colors: ColorOptions {
            monochrome: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let report = optimize(&mut file, &opts);
    assert_eq!(report.colors_modified, 2);
    assert_eq!(u32_of(&file.records[0], 8), 0);
    assert_eq!(u32_of(&file.records[1], 40), 0);
}

#[test]
fn palette_entries_are_rgb_ordered() {
    let data = build(vec![palette_entries(&[
        [255, 255, 255, 0],
        [10, 20, 30, 0],
    ])]);
    let mut file = EmfFile::parse(&data).unwrap();
    let opts = OptimizeOptions {
        colors: ColorOptions {
            target: rgb_colorref(255, 0, 0),
            ..Default::default()
        },
        ..Default::default()
    };
    optimize(&mut file, &opts);
    assert_eq!(&file.records[0].data[20..24], &[255, 0, 0, 0]);
    assert_eq!(&file.records[0].data[24..28], &[10, 20, 30, 0]);
}

#[test]
fn strip_emf_plus_removes_comments() {
    let data = build(vec![emf_plus_comment(), font(1, 400)]);
    let mut file = EmfFile::parse(&data).unwrap();
    let report = optimize(
        &mut file,
        &OptimizeOptions {
            strip_emf_plus: true,
            ..Default::default()
        },
    );
    assert_eq!(report.records_removed, 1);
    assert_eq!(file.records.len(), 2);
    let reparsed = EmfFile::parse(&file.to_bytes()).unwrap();
    assert_eq!(reparsed.header.records, 3);
}
