//! PDF 比对：保留副文件原样，在其上叠加高亮注释（PDF 原生标注，可在阅读器里删除）。
//!
//! PDF 没有“段落”概念，这里通过解析内容流估算每段文字的坐标与大小，
//! 再按文本行做对比。坐标是近似值，适合常规排版文档。

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use lopdf::Encoding;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, dictionary};

use crate::color::{ColorSpec, StyleKind};
use crate::diff::{self, Granularity, Kind};
use crate::report::DiffReport;

pub struct PdfOptions {
    pub mark: ColorSpec,
    pub missing: ColorSpec,
    pub style: StyleKind,
    pub insert_missing: bool,
    pub granularity: Granularity,
}

/* ------------------------------ 几何基础 ------------------------------ */

#[derive(Debug, Clone, Copy)]
struct Matrix {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Matrix {
    const IDENTITY: Matrix = Matrix {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    fn multiply(&self, m: &Matrix) -> Matrix {
        Matrix {
            a: self.a * m.a + self.b * m.c,
            b: self.a * m.b + self.b * m.d,
            c: self.c * m.a + self.d * m.c,
            d: self.c * m.b + self.d * m.d,
            e: self.e * m.a + self.f * m.c + m.e,
            f: self.e * m.b + self.f * m.d + m.f,
        }
    }

    fn translation(tx: f64, ty: f64) -> Matrix {
        Matrix {
            e: tx,
            f: ty,
            ..Matrix::IDENTITY
        }
    }

    fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x * self.a + y * self.c + self.e,
            x * self.b + y * self.d + self.f,
        )
    }

    fn scale_x(&self) -> f64 {
        self.a.hypot(self.b).max(0.01)
    }

    fn scale_y(&self) -> f64 {
        self.c.hypot(self.d).max(0.01)
    }
}

#[derive(Debug, Clone)]
struct TextItem {
    text: String,
    x: f64,
    y: f64,
    width: f64,
    size: f64,
}

#[derive(Debug, Clone)]
struct Segment {
    start: usize,
    end: usize,
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Line {
    pub text: String,
    segments: Vec<Segment>,
}

/* ------------------------------ 入口 ------------------------------ */

pub fn compare(
    master: &Path,
    secondary: &Path,
    output: &Path,
    opts: &PdfOptions,
) -> Result<DiffReport> {
    let master_doc = Document::load(master)
        .with_context(|| format!("无法读取主文件 PDF: {}", master.display()))?;
    let mut doc = Document::load(secondary)
        .with_context(|| format!("无法读取副文件 PDF: {}", secondary.display()))?;

    let mut report = DiffReport::new(master, secondary, output);

    let master_pages: Vec<ObjectId> = master_doc.get_pages().values().copied().collect();
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();

    for (idx, page_id) in pages.iter().enumerate() {
        let sec_lines = extract_lines(&doc, *page_id).unwrap_or_default();
        let sec_texts: Vec<String> = sec_lines.iter().map(|l| l.text.clone()).collect();

        let Some(master_page) = master_pages.get(idx).copied() else {
            // 副文件多出来的整页
            let page_no = idx + 1;
            let text = sec_texts
                .iter()
                .filter(|t| !t.trim().is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            report.push(format!("第 {page_no} 页"), Kind::OnlySecondary, "", text);
            add_page_border(&mut doc, *page_id, &opts.mark)?;
            continue;
        };

        let m_lines = extract_lines(&master_doc, master_page).unwrap_or_default();
        let m_texts: Vec<String> = m_lines.iter().map(|l| l.text.clone()).collect();
        let changes = diff::align_blocks(&m_texts, &sec_texts, opts.granularity);
        apply_page_changes(
            &mut doc,
            *page_id,
            idx + 1,
            &m_lines,
            &sec_lines,
            &changes,
            opts,
            &mut report,
        )?;
    }

    for idx in pages.len()..master_pages.len() {
        report.push(
            format!("第 {} 页", idx + 1),
            Kind::OnlyMaster,
            "整页仅主文件有",
            "",
        );
    }

    doc.save(output)
        .with_context(|| format!("写出 PDF 失败: {}", output.display()))?;
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn apply_page_changes(
    doc: &mut Document,
    page_id: ObjectId,
    page_no: usize,
    m_lines: &[Line],
    lines: &[Line],
    changes: &[diff::BlockChange],
    opts: &PdfOptions,
    report: &mut DiffReport,
) -> Result<()> {
    let mut notes: Vec<String> = Vec::new();

    for ch in changes {
        match ch.kind {
            Kind::Same => {}
            Kind::OnlySecondary => {
                if let Some(si) = ch.secondary {
                    let line = &lines[si];
                    let text = line.text.clone();
                    if text.trim().is_empty() {
                        continue;
                    }
                    let rects: Vec<[f64; 4]> = line
                        .segments
                        .iter()
                        .map(|s| [s.x0, s.y0, s.x1, s.y1])
                        .collect();
                    if opts.style.use_highlight() {
                        add_highlight(
                            doc,
                            page_id,
                            &rects,
                            &opts.mark,
                            &format!("仅副文件有：{text}"),
                        )?;
                    }
                    report.push(format!("第 {page_no} 页"), Kind::OnlySecondary, "", text);
                }
            }
            Kind::Modified => {
                let (Some(si), Some(mi)) = (ch.secondary, ch.master) else {
                    continue;
                };
                let line = &lines[si];
                let marks = &ch.marks;
                let mut rects: Vec<[f64; 4]> = line
                    .segments
                    .iter()
                    .filter(|s| marks.iter().any(|m| m.start < s.end && m.end > s.start))
                    .map(|s| [s.x0, s.y0, s.x1, s.y1])
                    .collect();
                if rects.is_empty() {
                    rects = line
                        .segments
                        .iter()
                        .map(|s| [s.x0, s.y0, s.x1, s.y1])
                        .collect();
                }
                if opts.style.use_highlight() {
                    add_highlight(doc, page_id, &rects, &opts.mark, "与主文件不同")?;
                }
                let m_text = m_lines.get(mi).map(|l| l.text.clone()).unwrap_or_default();
                report.push(
                    format!("第 {page_no} 页 第 {} 行", si + 1),
                    Kind::Modified,
                    m_text,
                    line.text.clone(),
                );
            }
            Kind::OnlyMaster => {
                let Some(mi) = ch.master else { continue };
                let text = m_lines.get(mi).map(|l| l.text.clone()).unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                report.push(
                    format!("第 {page_no} 页 第 {} 行", mi + 1),
                    Kind::OnlyMaster,
                    text.clone(),
                    "",
                );
                if opts.insert_missing {
                    notes.push(format!("该页缺少：{text}"));
                }
            }
        }
    }

    if !notes.is_empty() {
        let (w, h) = page_size(doc, page_id);
        let contents = format!("DocTool：本页存在仅主文件有的内容。\n{}", notes.join("\n"));
        add_note(
            doc,
            page_id,
            [w - 42.0, h - 42.0, w - 22.0, h - 22.0],
            &contents,
            &opts.missing,
        )?;
    }
    Ok(())
}

/* --------------------------- 文本提取 --------------------------- */

fn extract_lines(doc: &Document, page_id: ObjectId) -> Result<Vec<Line>> {
    let items = extract_items(doc, page_id)?;
    Ok(group_lines(items))
}

fn extract_items(doc: &Document, page_id: ObjectId) -> Result<Vec<TextItem>> {
    let fonts = doc.get_page_fonts(page_id).unwrap_or_default();
    let mut encodings: HashMap<String, Encoding<'_>> = HashMap::new();
    for (name, dict) in &fonts {
        if let Ok(enc) = dict.get_font_encoding(doc) {
            encodings.insert(String::from_utf8_lossy(name).to_string(), enc);
        }
    }

    let content_data = doc.get_page_content(page_id);
    let content = match Content::decode(&content_data) {
        Ok(c) => c,
        Err(_) => return Ok(Vec::new()),
    };

    let mut state = TextState::default();
    let mut stack: Vec<TextState> = Vec::new();
    let mut tm = Matrix::IDENTITY;
    let mut tlm = Matrix::IDENTITY;
    let mut items = Vec::new();

    for op in &content.operations {
        apply_operator(
            op, &mut state, &mut stack, &mut tm, &mut tlm, &encodings, &mut items,
        );
    }
    Ok(items)
}

#[derive(Debug, Clone)]
struct TextState {
    ctm: Matrix,
    font: Option<String>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    h_scale: f64,
    leading: f64,
    rise: f64,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            ctm: Matrix::IDENTITY,
            font: None,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            h_scale: 1.0,
            leading: 0.0,
            rise: 0.0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_operator(
    op: &Operation,
    st: &mut TextState,
    stack: &mut Vec<TextState>,
    tm: &mut Matrix,
    tlm: &mut Matrix,
    encodings: &HashMap<String, Encoding<'_>>,
    items: &mut Vec<TextItem>,
) {
    let n = |i: usize| op.operands.get(i).and_then(num);
    match op.operator.as_str() {
        "q" => stack.push(st.clone()),
        "Q" => {
            if let Some(prev) = stack.pop() {
                *st = prev;
            }
        }
        "cm" => {
            if let (Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)) =
                (n(0), n(1), n(2), n(3), n(4), n(5))
            {
                st.ctm = Matrix { a, b, c, d, e, f }.multiply(&st.ctm);
            }
        }
        "BT" => {
            *tm = Matrix::IDENTITY;
            *tlm = Matrix::IDENTITY;
        }
        "Tf" => {
            if let Some(Ok(name)) = op.operands.first().map(Object::as_name) {
                st.font = Some(String::from_utf8_lossy(name).to_string());
            }
            if let Some(size) = n(1) {
                st.size = size;
            }
        }
        "Tc" => {
            if let Some(v) = n(0) {
                st.char_spacing = v;
            }
        }
        "Tw" => {
            if let Some(v) = n(0) {
                st.word_spacing = v;
            }
        }
        "Tz" => {
            if let Some(v) = n(0) {
                st.h_scale = v / 100.0;
            }
        }
        "TL" => {
            if let Some(v) = n(0) {
                st.leading = v;
            }
        }
        "Ts" => {
            if let Some(v) = n(0) {
                st.rise = v;
            }
        }
        "Td" | "TD" => {
            let (tx, ty) = (n(0).unwrap_or(0.0), n(1).unwrap_or(0.0));
            if op.operator == "TD" {
                st.leading = -ty;
            }
            *tlm = Matrix::translation(tx, ty).multiply(tlm);
            *tm = *tlm;
        }
        "Tm" => {
            if let (Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)) =
                (n(0), n(1), n(2), n(3), n(4), n(5))
            {
                *tm = Matrix { a, b, c, d, e, f };
                *tlm = *tm;
            }
        }
        "T*" => {
            *tlm = Matrix::translation(0.0, -st.leading).multiply(tlm);
            *tm = *tlm;
        }
        "Tj" => {
            if let Some(Ok(bytes)) = op.operands.first().map(Object::as_str) {
                show_text(bytes, st, tm, encodings, items);
            }
        }
        "'" => {
            *tlm = Matrix::translation(0.0, -st.leading).multiply(tlm);
            *tm = *tlm;
            if let Some(Ok(bytes)) = op.operands.first().map(Object::as_str) {
                show_text(bytes, st, tm, encodings, items);
            }
        }
        "\"" => {
            if let Some(Ok(bytes)) = op.operands.get(2).map(Object::as_str) {
                *tlm = Matrix::translation(0.0, -st.leading).multiply(tlm);
                *tm = *tlm;
                show_text(bytes, st, tm, encodings, items);
            }
        }
        "TJ" => {
            if let Some(Object::Array(arr)) = op.operands.first() {
                for el in arr {
                    match el {
                        Object::Integer(_) | Object::Real(_) => {
                            if let Some(v) = num(el) {
                                let tx = -v / 1000.0 * st.size * st.h_scale;
                                *tm = Matrix::translation(tx, 0.0).multiply(tm);
                            }
                        }
                        Object::String(bytes, _) => show_text(bytes, st, tm, encodings, items),
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
}

fn show_text(
    bytes: &[u8],
    st: &TextState,
    tm: &mut Matrix,
    encodings: &HashMap<String, Encoding<'_>>,
    items: &mut Vec<TextItem>,
) {
    let text = match st.font.as_ref().and_then(|f| encodings.get(f)) {
        Some(enc) => enc.bytes_to_string(bytes).unwrap_or_default(),
        None => String::from_utf8_lossy(bytes).to_string(),
    };
    if text.is_empty() {
        return;
    }

    let (x, y) = st.ctm.apply(tm.e, tm.f + st.rise);
    let size = (st.size * st.ctm.scale_y()).abs();
    let scale_x = st.ctm.scale_x();

    let mut advance = 0.0;
    for c in text.chars() {
        let em = if c.is_ascii() { 0.52 } else { 1.0 };
        advance += st.size * em * st.h_scale + st.char_spacing;
        if c == ' ' {
            advance += st.word_spacing;
        }
    }
    let width = advance * scale_x;

    items.push(TextItem {
        text: text.clone(),
        x,
        y,
        width,
        size: if size > 0.1 { size } else { 10.0 },
    });

    *tm = Matrix::translation(advance, 0.0).multiply(tm);
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

fn group_lines(items: Vec<TextItem>) -> Vec<Line> {
    let mut items = items;
    items.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut lines: Vec<Line> = Vec::new();
    let mut current: Vec<TextItem> = Vec::new();
    let mut current_y = 0.0f64;
    let mut current_size = 10.0f64;

    fn flush(current: &mut Vec<TextItem>, lines: &mut Vec<Line>) {
        if current.is_empty() {
            return;
        }
        let mut items = std::mem::take(current);
        items.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut line = Line::default();
        let mut pos = 0usize;
        let mut prev_end: Option<(f64, f64)> = None;
        for item in items {
            if let Some((end, size)) = prev_end {
                if item.x - end > size.max(4.0) * 0.3 && !line.text.ends_with(' ') {
                    line.text.push(' ');
                    pos += 1;
                }
            }
            let start = pos;
            line.text.push_str(&item.text);
            pos += item.text.chars().count();
            line.segments.push(Segment {
                start,
                end: pos,
                x0: item.x,
                x1: item.x + item.width.max(item.size * 0.3),
                y0: item.y - item.size * 0.25,
                y1: item.y + item.size * 0.85,
            });
            prev_end = Some((item.x + item.width, item.size));
        }
        lines.push(line);
    }

    for item in items {
        if current.is_empty() {
            current_y = item.y;
            current_size = item.size;
            current.push(item);
            continue;
        }
        let tol = current_size.max(4.0) * 0.55;
        if (item.y - current_y).abs() <= tol {
            current.push(item);
        } else {
            flush(&mut current, &mut lines);
            current_y = item.y;
            current_size = item.size;
            current.push(item);
        }
    }
    flush(&mut current, &mut lines);
    lines
}

/* --------------------------- 注释写入 --------------------------- */

fn add_highlight(
    doc: &mut Document,
    page_id: ObjectId,
    rects: &[[f64; 4]],
    color: &ColorSpec,
    contents: &str,
) -> Result<()> {
    let rects: Vec<[f64; 4]> = rects.iter().copied().filter(|r| r[2] > r[0]).collect();
    if rects.is_empty() {
        return Ok(());
    }
    let (cx0, cy0, cx1, cy1) = rects.iter().fold(
        (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
        |(x0, y0, x1, y1), r| (x0.min(r[0]), y0.min(r[1]), x1.max(r[2]), y1.max(r[3])),
    );
    let rgb = color.pdf_rgb();
    let mut quads = Vec::with_capacity(rects.len() * 8);
    for r in &rects {
        quads.extend([r[0], r[3], r[2], r[3], r[0], r[1], r[2], r[1]]);
    }

    let mut dict = Dictionary::new();
    dict.set("Type", "Annot");
    dict.set("Subtype", "Highlight");
    dict.set("Rect", rect(cx0, cy0, cx1, cy1));
    dict.set(
        "QuadPoints",
        Object::Array(quads.into_iter().map(real).collect()),
    );
    dict.set("C", color_array(rgb));
    dict.set("CA", 0.35);
    dict.set("F", 4);
    dict.set("T", Object::string_literal("DocTool"));
    dict.set("Contents", Object::string_literal(contents));
    push_annotation(doc, page_id, dict)
}

fn add_note(
    doc: &mut Document,
    page_id: ObjectId,
    rect: [f64; 4],
    contents: &str,
    color: &ColorSpec,
) -> Result<()> {
    let mut dict = Dictionary::new();
    dict.set("Type", "Annot");
    dict.set("Subtype", "Text");
    dict.set("Rect", rect_obj(rect));
    dict.set("C", color_array(color.pdf_rgb()));
    dict.set("F", 4);
    dict.set("Name", "Note");
    dict.set("T", Object::string_literal("DocTool"));
    dict.set("Contents", Object::string_literal(contents));
    push_annotation(doc, page_id, dict)
}

fn add_page_border(doc: &mut Document, page_id: ObjectId, color: &ColorSpec) -> Result<()> {
    let (w, h) = page_size(doc, page_id);
    let mut dict = Dictionary::new();
    dict.set("Type", "Annot");
    dict.set("Subtype", "Square");
    dict.set("Rect", rect(2.0, 2.0, w - 2.0, h - 2.0));
    dict.set("C", color_array(color.bold_pdf_rgb()));
    dict.set("F", 4);
    dict.set("T", Object::string_literal("DocTool"));
    dict.set("Contents", Object::string_literal("这一页仅在副文件中存在"));
    dict.set("BS", dictionary! { "W" => 3 });
    push_annotation(doc, page_id, dict)
}

fn push_annotation(doc: &mut Document, page_id: ObjectId, dict: Dictionary) -> Result<()> {
    let id = doc.add_object(dict);
    let mut annots: Vec<Object> = Vec::new();
    if let Ok(page) = doc.get_dictionary(page_id) {
        match page.get(b"Annots") {
            Ok(Object::Array(a)) => annots = a.clone(),
            Ok(Object::Reference(r)) => {
                if let Ok(Object::Array(a)) = doc.get_object(*r) {
                    annots = a.clone();
                }
            }
            _ => {}
        }
    }
    annots.push(Object::Reference(id));
    let page = doc
        .get_dictionary_mut(page_id)
        .context("页面对象不是字典")?;
    page.set("Annots", Object::Array(annots));
    Ok(())
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Object {
    Object::Array(vec![real(x0), real(y0), real(x1), real(y1)])
}

fn rect_obj(r: [f64; 4]) -> Object {
    rect(r[0], r[1], r[2], r[3])
}

fn real(v: f64) -> Object {
    Object::Real(v as f32)
}

fn color_array(rgb: [f32; 3]) -> Object {
    Object::Array(rgb.iter().map(|c| Object::Real(*c)).collect())
}

fn page_size(doc: &Document, page_id: ObjectId) -> (f64, f64) {
    let mut dict_id = Some(page_id);
    for _ in 0..8 {
        let Some(id) = dict_id else { break };
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        if let Ok(Object::Array(b)) = dict.get(b"MediaBox") {
            if b.len() == 4 {
                if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                    b.first().and_then(num),
                    b.get(1).and_then(num),
                    b.get(2).and_then(num),
                    b.get(3).and_then(num),
                ) {
                    return ((x1 - x0).abs(), (y1 - y0).abs());
                }
            }
        }
        dict_id = match dict.get(b"Parent") {
            Ok(Object::Reference(r)) => Some(*r),
            _ => None,
        };
    }
    (595.0, 842.0)
}
