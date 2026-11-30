//! DocTool：以主文件为范本，复制副文件并标记两者的全部差异。

pub mod color;
pub mod diff;
pub mod docx;
pub mod pdf;
pub mod report;
pub mod xlsx;
pub mod xml;

use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::color::{ColorSpec, StyleKind};
use crate::diff::Granularity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Docx,
    Xlsx,
    Pdf,
}

impl Format {
    pub fn from_path(path: &Path) -> Result<Self> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "docx" => Ok(Format::Docx),
            "xlsx" | "xlsm" => Ok(Format::Xlsx),
            "pdf" => Ok(Format::Pdf),
            other => bail!("不支持的文件类型: .{other}（仅支持 docx / xlsx / pdf）"),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Docx => "docx",
            Format::Xlsx => "xlsx",
            Format::Pdf => "pdf",
        }
    }
}

/// 运行一次比对，返回差异报告。
pub fn run(
    master: &Path,
    secondary: &Path,
    output: &Path,
    color: &ColorSpec,
    missing_color: &ColorSpec,
    style: StyleKind,
    granularity: Granularity,
    insert_missing: bool,
) -> Result<report::DiffReport> {
    if !master.is_file() {
        bail!("主文件不存在: {}", master.display());
    }
    if !secondary.is_file() {
        bail!("副文件不存在: {}", secondary.display());
    }
    let m_fmt = Format::from_path(master)?;
    let s_fmt = Format::from_path(secondary).with_context(|| "无法识别副文件类型")?;
    if m_fmt != s_fmt {
        bail!(
            "主副文件类型必须相同（主文件 {:?}，副文件 {:?}）",
            m_fmt,
            s_fmt
        );
    }

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }

    match m_fmt {
        Format::Docx => {
            let mut opts = docx::DocxOptions::new(color.clone(), missing_color.clone());
            opts.style = style;
            opts.granularity = granularity;
            opts.insert_missing = insert_missing;
            docx::compare(master, secondary, output, &opts)
        }
        Format::Xlsx => {
            let opts = xlsx::XlsxOptions {
                mark: color.clone(),
                missing: missing_color.clone(),
                style,
                insert_missing,
            };
            xlsx::compare(master, secondary, output, &opts)
        }
        Format::Pdf => {
            let opts = pdf::PdfOptions {
                mark: color.clone(),
                missing: missing_color.clone(),
                style,
                insert_missing,
                granularity,
            };
            pdf::compare(master, secondary, output, &opts)
        }
    }
}

/// 根据副文件路径生成默认输出路径：`原名_marked.扩展名`
pub fn default_output(secondary: &Path) -> std::path::PathBuf {
    let stem = secondary
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = secondary
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("out");
    let mut path = secondary.to_path_buf();
    path.set_file_name(format!("{stem}_marked.{ext}"));
    path
}

/// 默认报告路径：`原名_marked.report.md`
pub fn default_report(output: &Path) -> std::path::PathBuf {
    let stem = output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("report");
    let mut path = output.to_path_buf();
    path.set_file_name(format!("{stem}.report.md"));
    path
}
