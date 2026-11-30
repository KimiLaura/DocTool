//! Word (.docx) 比对：以副文件副本为底稿，把与主文件不同的内容标色。
//!
//! 只改写 `word/document.xml`，其余部件原样复制，因此不会破坏图片、样式、
//! 页眉页脚等任何内容；属性前缀（`w:val`、`xml:space` 等）也原样保留。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result};

use crate::color::{ColorSpec, StyleKind};
use crate::diff::{self, BlockChange, Granularity, Kind};
use crate::report::DiffReport;
use crate::xml::{self, Element, Node};

const DOC_PART: &str = "word/document.xml";

pub struct DocxOptions {
    pub mark: ColorSpec,
    pub missing: ColorSpec,
    pub style: StyleKind,
    pub insert_missing: bool,
    pub granularity: Granularity,
}

impl DocxOptions {
    pub fn new(mark: ColorSpec, missing: ColorSpec) -> Self {
        Self {
            mark,
            missing,
            style: StyleKind::Both,
            insert_missing: true,
            granularity: Granularity::Token,
        }
    }
}

pub fn compare(
    master: &Path,
    secondary: &Path,
    output: &Path,
    opts: &DocxOptions,
) -> Result<DiffReport> {
    let sec_entries = read_zip(secondary)?;
    let master_entries = read_zip(master)?;

    let mut sec_root = parse_part(&sec_entries, DOC_PART)?;
    let master_root = parse_part(&master_entries, DOC_PART)?;

    let master_blocks = collect_paragraphs(&master_root);
    let sec_blocks = collect_paragraphs(&sec_root);
    let changes = diff::align_blocks(&master_blocks, &sec_blocks, opts.granularity);

    let mut report = DiffReport::new(master, secondary, output);
    apply_changes(
        &mut sec_root,
        &changes,
        &sec_blocks,
        &master_blocks,
        opts,
        &mut report,
    );

    write_docx(&sec_entries, DOC_PART, &sec_root, output)?;
    Ok(report)
}

/* ----------------------------- zip 读写 ----------------------------- */

fn read_zip(path: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let file = File::open(path).with_context(|| format!("无法打开文件: {}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("不是有效的 docx（zip）文件: {}", path.display()))?;
    let mut out = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.to_string();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        out.push((name, buf));
    }
    Ok(out)
}

fn parse_part(entries: &[(String, Vec<u8>)], part: &str) -> Result<Element> {
    let data = entries
        .iter()
        .find(|(name, _)| name == part)
        .map(|(_, data)| data)
        .with_context(|| format!("docx 中缺少 {part}"))?;
    xml::parse(data).with_context(|| format!("解析 {part} 失败"))
}

fn write_docx(
    entries: &[(String, Vec<u8>)],
    part: &str,
    root: &Element,
    output: &Path,
) -> Result<()> {
    let file =
        File::create(output).with_context(|| format!("无法创建输出文件: {}", output.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        zip.start_file(name.clone(), options)?;
        if name == part {
            zip.write_all(&xml::to_bytes(root))?;
        } else {
            zip.write_all(data)?;
        }
    }
    zip.finish()?;
    Ok(())
}

/* --------------------------- 段落文本提取 --------------------------- */

/// 判断元素是否为 w 命名空间下的 `name`（兼容省略前缀的写法）。
fn is_w(el: &Element, name: &str) -> bool {
    match el.name.rsplit_once(':') {
        Some((prefix, local)) => local == name && prefix == "w",
        None => el.name == name,
    }
}

fn is_w_node(node: &Node, name: &str) -> bool {
    matches!(node, Node::Element(e) if is_w(e, name))
}

fn collect_paragraphs(root: &Element) -> Vec<String> {
    let mut out = Vec::new();
    walk_collect(root, &mut out);
    out
}

fn walk_collect(el: &Element, out: &mut Vec<String>) {
    for child in &el.children {
        if let Node::Element(e) = child {
            if is_w(e, "p") {
                out.push(paragraph_text(e));
            } else {
                walk_collect(e, out);
            }
        }
    }
}

fn paragraph_text(p: &Element) -> String {
    let mut out = String::new();
    collect_text(p, &mut out);
    out
}

fn collect_text(el: &Element, out: &mut String) {
    for child in &el.children {
        if let Node::Element(e) = child {
            if is_w(e, "p") {
                continue;
            }
            if is_w(e, "t") {
                out.push_str(&e.direct_text());
            } else if is_w(e, "tab") {
                out.push('\t');
            } else if is_w(e, "br") || is_w(e, "cr") {
                out.push('\n');
            } else {
                collect_text(e, out);
            }
        }
    }
}

/* ----------------------------- 应用差异 ----------------------------- */

struct ApplyCtx<'a> {
    opts: &'a DocxOptions,
    changes: &'a [BlockChange],
    sec_texts: &'a [String],
    master_texts: &'a [String],
    by_secondary: Vec<Option<usize>>,
    notes: BTreeMap<usize, Vec<String>>,
    next_sec: usize,
    report: &'a mut DiffReport,
}

fn apply_changes(
    root: &mut Element,
    changes: &[BlockChange],
    sec_texts: &[String],
    master_texts: &[String],
    opts: &DocxOptions,
    report: &mut DiffReport,
) {
    let mut by_secondary = vec![None; sec_texts.len()];
    let mut notes: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut seen = 0usize;

    for (ci, ch) in changes.iter().enumerate() {
        if ch.kind == Kind::OnlyMaster {
            let text = ch
                .master
                .map(|i| master_texts[i].clone())
                .unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }
            let location = format!("第 {} 段前", seen + 1);
            report.push(location, Kind::OnlyMaster, text.clone(), "");
            if opts.insert_missing {
                notes.entry(seen).or_default().push(text);
            }
        } else if let Some(si) = ch.secondary {
            by_secondary[si] = Some(ci);
            seen = seen.max(si + 1);
        }
    }

    let mut ctx = ApplyCtx {
        opts,
        changes,
        sec_texts,
        master_texts,
        by_secondary,
        notes,
        next_sec: 0,
        report,
    };

    process_container(root, &mut ctx);

    // 文档末尾可能还有“仅主文件有”的段落
    let rest_keys: Vec<usize> = ctx.notes.keys().copied().collect();
    let mut tail: Vec<Element> = Vec::new();
    for key in rest_keys {
        if let Some(list) = ctx.notes.remove(&key) {
            for text in list {
                tail.push(note_paragraph(&text, opts));
            }
        }
    }
    if !tail.is_empty() {
        if let Some(body) = root.children.iter_mut().find_map(|node| match node {
            Node::Element(e) if is_w(e, "body") => Some(e),
            _ => None,
        }) {
            let insert_at = body
                .children
                .iter()
                .rposition(|n| is_w_node(n, "sectPr"))
                .unwrap_or(body.children.len());
            let nodes = tail.into_iter().map(Node::Element);
            body.children.splice(insert_at..insert_at, nodes);
        }
    }
}

fn process_container(parent: &mut Element, ctx: &mut ApplyCtx<'_>) {
    let old = std::mem::take(&mut parent.children);
    let mut new_children: Vec<Node> = Vec::with_capacity(old.len() + 4);
    for child in old {
        match child {
            Node::Element(mut el) => {
                if is_w(&el, "p") {
                    let pos = ctx.next_sec;
                    if let Some(list) = ctx.notes.remove(&pos) {
                        for text in list {
                            new_children.push(Node::Element(note_paragraph(&text, ctx.opts)));
                        }
                    }
                    if let Some(ci) = ctx.by_secondary.get(pos).copied().flatten() {
                        let change = &ctx.changes[ci];
                        if change.kind != Kind::Same {
                            let marks = change.marks.clone();
                            if !marks.is_empty() {
                                apply_marks(&mut el, &marks, ctx.opts);
                            }
                            let m_text = change
                                .master
                                .map(|i| ctx.master_texts[i].clone())
                                .unwrap_or_default();
                            let s_text = change
                                .secondary
                                .map(|i| ctx.sec_texts[i].clone())
                                .unwrap_or_default();
                            ctx.report.push(
                                format!("第 {} 段", pos + 1),
                                change.kind,
                                m_text,
                                s_text,
                            );
                        }
                    }
                    ctx.next_sec += 1;
                    new_children.push(Node::Element(el));
                } else {
                    process_container(&mut el, ctx);
                    new_children.push(Node::Element(el));
                }
            }
            other => new_children.push(other),
        }
    }
    parent.children = new_children;
}

/* --------------------------- 段落内着色 --------------------------- */

fn apply_marks(p: &mut Element, marks: &[Range<usize>], opts: &DocxOptions) {
    let mut base = 0usize;
    apply_in_container(p, marks, &mut base, opts);
}

fn apply_in_container(
    el: &mut Element,
    marks: &[Range<usize>],
    base: &mut usize,
    opts: &DocxOptions,
) {
    let old = std::mem::take(&mut el.children);
    let mut new_children: Vec<Node> = Vec::with_capacity(old.len() + 4);
    for child in old {
        match child {
            Node::Element(mut e) => {
                if is_w(&e, "p") {
                    // 嵌套段落（文本框等）不参与本段着色
                    new_children.push(Node::Element(e));
                } else if is_w(&e, "r") {
                    let text = run_text(&e);
                    let len = diff::char_len(&text);
                    let start = *base;
                    let end = start + len;
                    *base = end;
                    if len > 0 && intersects(marks, start, end) {
                        let reps = split_run(e, &text, start, marks, opts);
                        new_children.extend(reps.into_iter().map(Node::Element));
                    } else {
                        new_children.push(Node::Element(e));
                    }
                } else {
                    apply_in_container(&mut e, marks, base, opts);
                    new_children.push(Node::Element(e));
                }
            }
            other => new_children.push(other),
        }
    }
    el.children = new_children;
}

fn intersects(marks: &[Range<usize>], start: usize, end: usize) -> bool {
    marks.iter().any(|m| m.start < end && m.end > start)
}

fn run_text(run: &Element) -> String {
    let mut out = String::new();
    for child in &run.children {
        if let Node::Element(e) = child {
            if is_w(e, "t") {
                out.push_str(&e.direct_text());
            }
        }
    }
    out
}

/// 只有一个 w:t 的简单 run 可以按字符拆分成多个 run；复杂 run 整体标记。
fn is_simple_run(run: &Element) -> bool {
    let mut t_count = 0;
    for child in &run.children {
        match child {
            Node::Element(e) if is_w(e, "rPr") => {}
            Node::Element(e) if is_w(e, "t") => {
                t_count += 1;
                if t_count > 1 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    t_count == 1
}

fn split_run(
    run: Element,
    text: &str,
    base: usize,
    marks: &[Range<usize>],
    opts: &DocxOptions,
) -> Vec<Element> {
    if !is_simple_run(&run) {
        let mut run = run;
        add_props(&mut run, &opts.mark, opts.style);
        return vec![run];
    }

    let chars: Vec<char> = text.chars().collect();
    let local: Vec<Range<usize>> = marks
        .iter()
        .filter_map(|m| {
            let s = m.start.max(base).saturating_sub(base);
            let e = m.end.min(base + chars.len()).saturating_sub(base);
            (s < e).then_some(s..e)
        })
        .collect();

    let mut out = Vec::new();
    for (s, e, marked) in diff::segments(chars.len(), &local) {
        if s >= e {
            continue;
        }
        let seg: String = chars[s..e].iter().collect();
        let mut new_run = run.clone();
        set_run_text(&mut new_run, &seg);
        if marked {
            add_props(&mut new_run, &opts.mark, opts.style);
        }
        out.push(new_run);
    }
    if out.is_empty() {
        out.push(run);
    }
    out
}

fn set_run_text(run: &mut Element, text: &str) {
    let mut done = false;
    let mut keep: Vec<Node> = Vec::new();
    for child in std::mem::take(&mut run.children) {
        match child {
            Node::Element(mut e) if is_w(&e, "t") => {
                if !done {
                    e.set_text(text);
                    e.set("xml:space", "preserve");
                    keep.push(Node::Element(e));
                    done = true;
                }
            }
            other => keep.push(other),
        }
    }
    if !done {
        keep.push(Node::Element(text_element(text)));
    }
    run.children = keep;
}

fn add_props(run: &mut Element, color: &ColorSpec, style: StyleKind) {
    let idx = match run.children.iter().position(|n| is_w_node(n, "rPr")) {
        Some(i) => i,
        None => {
            run.children.insert(0, Node::Element(elem_w("rPr", &[])));
            0
        }
    };
    let Some(Node::Element(rpr)) = run.children.get_mut(idx) else {
        return;
    };
    rpr.children
        .retain(|c| !is_w_node(c, "highlight") && !is_w_node(c, "color"));
    if style.use_highlight() {
        rpr.children.push(Node::Element(elem_w(
            "highlight",
            &[("w:val", color.word_highlight)],
        )));
    }
    if style.use_font() {
        rpr.children
            .push(Node::Element(elem_w("color", &[("w:val", &color.hex)])));
    }
}

fn note_paragraph(text: &str, opts: &DocxOptions) -> Element {
    let mut p = elem_w("p", &[]);
    let mut r = elem_w("r", &[]);
    let mut rpr = elem_w("rPr", &[]);
    if opts.style.use_highlight() {
        rpr.children.push(Node::Element(elem_w(
            "highlight",
            &[("w:val", opts.missing.word_highlight)],
        )));
    }
    if opts.style.use_font() {
        rpr.children.push(Node::Element(elem_w(
            "color",
            &[("w:val", &opts.missing.hex)],
        )));
    }
    rpr.children.push(Node::Element(elem_w("i", &[])));
    r.children.push(Node::Element(rpr));
    r.children.push(Node::Element(text_element(&format!(
        "【仅主文件有】{text}"
    ))));
    p.children.push(Node::Element(r));
    p
}

fn text_element(text: &str) -> Element {
    let mut t = elem_w("t", &[("xml:space", "preserve")]);
    t.set_text(text);
    t
}

fn elem_w(name: &str, attrs: &[(&str, &str)]) -> Element {
    let mut el = Element::new(format!("w:{name}"));
    for (k, v) in attrs {
        el.attrs.push(((*k).to_string(), (*v).to_string()));
    }
    el
}
