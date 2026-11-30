use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use umya_spreadsheet::reader::xlsx::read;
use umya_spreadsheet::writer::xlsx::write;
use zip::write::SimpleFileOptions;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("doctool_{}_{}", name, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/* ------------------------------ docx ------------------------------ */

const DOC_TEMPLATE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>{BODY}</w:body>
</w:document>"#;

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

fn paragraph(text: &str) -> String {
    format!(r#"<w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
}

fn build_docx(path: &Path, paragraphs: &[&str]) {
    let body: String = paragraphs.iter().map(|p| paragraph(p)).collect();
    let xml = DOC_TEMPLATE.replace("{BODY}", &body);

    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for (name, data) in [
        ("[Content_Types].xml", CONTENT_TYPES.to_string()),
        ("_rels/.rels", RELS.to_string()),
        ("word/document.xml", xml),
    ] {
        zip.start_file(name, opts).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn read_part(path: &Path, part: &str) -> String {
    let file = std::fs::File::open(path).unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    let mut entry = zip.by_name(part).unwrap();
    let mut out = String::new();
    entry.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn docx_marks_differences_and_inserts_missing() {
    let dir = temp_dir("docx");
    let master = dir.join("master.docx");
    let secondary = dir.join("secondary.docx");
    let output = dir.join("out.docx");

    build_docx(
        &master,
        &[
            "第一段：甲方应于2024年1月1日付款。",
            "第二段：仅主文件有的内容。",
            "第三段：共同内容。",
        ],
    );
    build_docx(
        &secondary,
        &["第一段：甲方应于2025年3月1日付款。", "第三段：共同内容。"],
    );

    let opts = doctool::docx::DocxOptions::new(
        doctool::color::ColorSpec::parse("red").unwrap(),
        doctool::color::ColorSpec::parse("green").unwrap(),
    );
    let report = doctool::docx::compare(&master, &secondary, &output, &opts).unwrap();

    let xml = read_part(&output, "word/document.xml");
    assert!(
        xml.contains(r#"w:highlight w:val="red""#),
        "缺少红色高亮: {xml}"
    );
    assert!(xml.contains("2025"), "差异文本被破坏: {xml}");
    assert!(xml.contains("【仅主文件有】"), "缺少缺失内容提示: {xml}");
    assert!(xml.contains("仅主文件有的内容"), "缺失内容被丢弃: {xml}");
    assert!(report.counts().0 >= 1);
    assert!(report.counts().1 >= 1);
}

/* ------------------------------ xlsx ------------------------------ */

#[test]
fn xlsx_marks_cells() {
    let dir = temp_dir("xlsx");
    let master = dir.join("master.xlsx");
    let secondary = dir.join("secondary.xlsx");
    let output = dir.join("out.xlsx");

    {
        let mut wb = umya_spreadsheet::new_file();
        {
            let ws = wb.sheet_mut(0).unwrap();
            ws.cell_mut((1, 1)).set_value("合同金额");
            ws.cell_mut((2, 1)).set_value("100");
            ws.cell_mut((3, 1)).set_value("仅主文件");
        }
        write(&wb, &master).unwrap();
    }
    {
        let mut wb = umya_spreadsheet::new_file();
        {
            let ws = wb.sheet_mut(0).unwrap();
            ws.cell_mut((1, 1)).set_value("合同金额");
            ws.cell_mut((2, 1)).set_value("200");
            ws.cell_mut((4, 1)).set_value("仅副文件");
        }
        write(&wb, &secondary).unwrap();
    }

    let opts = doctool::xlsx::XlsxOptions {
        mark: doctool::color::ColorSpec::parse("red").unwrap(),
        missing: doctool::color::ColorSpec::parse("green").unwrap(),
        style: doctool::color::StyleKind::Both,
        insert_missing: true,
    };
    let report = doctool::xlsx::compare(&master, &secondary, &output, &opts).unwrap();
    let (modified, only_master, only_secondary) = report.counts();
    assert_eq!((modified, only_master, only_secondary), (1, 1, 1));

    // 读回输出文件，确认颜色被写入
    let wb = read(&output).unwrap();
    let ws = wb.sheet(0).unwrap();
    let font_color = ws
        .cell((2, 1))
        .unwrap()
        .style()
        .font()
        .unwrap()
        .color()
        .argb_str();
    assert_eq!(font_color, "FFFF0000");
    assert!(ws.cell((4, 1)).unwrap().style().font().is_some());
}

/* ------------------------------ pdf ------------------------------ */

fn build_pdf(path: &Path, lines: &[&str]) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let mut ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
        Operation::new("TL", vec![18.into()]),
        Operation::new("Td", vec![72.into(), 720.into()]),
    ];
    for line in lines {
        ops.push(Operation::new("Tj", vec![Object::string_literal(*line)]));
        ops.push(Operation::new("T*", vec![]));
    }
    ops.push(Operation::new("ET", vec![]));

    let content = Content { operations: ops };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(path).unwrap();
}

#[test]
fn pdf_adds_highlights() {
    let dir = temp_dir("pdf");
    let master = dir.join("master.pdf");
    let secondary = dir.join("secondary.pdf");
    let output = dir.join("out.pdf");

    build_pdf(&master, &["合同金额：100 元", "共同条款"]);
    build_pdf(
        &secondary,
        &["合同金额：200 元", "仅副文件条款", "共同条款"],
    );

    let opts = doctool::pdf::PdfOptions {
        mark: doctool::color::ColorSpec::parse("red").unwrap(),
        missing: doctool::color::ColorSpec::parse("green").unwrap(),
        style: doctool::color::StyleKind::Both,
        insert_missing: true,
        granularity: doctool::diff::Granularity::Token,
    };
    let report = doctool::pdf::compare(&master, &secondary, &output, &opts).unwrap();
    assert!(report.counts().0 + report.counts().1 + report.counts().2 > 0);

    let doc = Document::load(&output).unwrap();
    let page_id = *doc.get_pages().values().next().unwrap();
    let annots = doc.get_page_annotations(page_id).unwrap();
    assert!(!annots.is_empty(), "没有写入任何注释");
}
