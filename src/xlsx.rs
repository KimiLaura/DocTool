//! Excel (.xlsx) 比对：以副文件副本为底稿，把与主文件不同的单元格标色。

use std::path::Path;

use anyhow::{Context, Result};
use umya_spreadsheet::{Cell, Color, Comment, Worksheet, reader, writer};

use crate::color::{ColorSpec, StyleKind};
use crate::diff::Kind;
use crate::report::DiffReport;

pub struct XlsxOptions {
    pub mark: ColorSpec,
    pub missing: ColorSpec,
    pub style: StyleKind,
    pub insert_missing: bool,
}

pub fn compare(
    master: &Path,
    secondary: &Path,
    output: &Path,
    opts: &XlsxOptions,
) -> Result<DiffReport> {
    let master_wb = reader::xlsx::read(master)
        .with_context(|| format!("无法读取主文件: {}", master.display()))?;
    let mut sec_wb = reader::xlsx::read(secondary)
        .with_context(|| format!("无法读取副文件: {}", secondary.display()))?;

    let mut report = DiffReport::new(master, secondary, output);

    let master_names: Vec<String> = master_wb
        .sheet_collection()
        .iter()
        .map(|s| s.name().to_string())
        .collect();

    let sec_count = sec_wb.sheet_count();
    for i in 0..sec_count {
        let name = sec_wb.sheet(i)?.name().to_string();
        match master_wb.sheet_by_name(&name) {
            Ok(ms) => {
                let ss = sec_wb.sheet_mut(i)?;
                compare_sheet(ms, ss, &name, opts, &mut report);
            }
            Err(_) => {
                // 整张表只在副文件里有
                let ss = sec_wb.sheet_mut(i)?;
                let coords: Vec<(u32, u32)> = ss
                    .cells()
                    .iter()
                    .filter(|c| !c.value().trim().is_empty())
                    .map(|c| (c.coordinate().col_num(), c.coordinate().row_num()))
                    .collect();
                for (col, row) in coords {
                    let cell = ss.cell_mut((col, row));
                    paint_cell(cell, &opts.mark, opts.style);
                    report.push(
                        format!("{}!{}", name, coord_name(col, row)),
                        Kind::OnlySecondary,
                        "",
                        cell.value().to_string(),
                    );
                }
                if ss.cells().iter().any(|c| !c.value().trim().is_empty()) {
                    report.push(
                        format!("工作表 {name}"),
                        Kind::OnlySecondary,
                        "",
                        "整张工作表仅副文件有",
                    );
                }
            }
        }
    }

    // 只存在于主文件的工作表
    for name in &master_names {
        if sec_wb.sheet_by_name(name).is_err() {
            report.push(
                format!("工作表 {name}"),
                Kind::OnlyMaster,
                "整张工作表仅主文件有",
                "",
            );
        }
    }

    writer::xlsx::write(&sec_wb, output)
        .with_context(|| format!("写出 Excel 失败: {}", output.display()))?;
    Ok(report)
}

fn compare_sheet(
    master: &Worksheet,
    sec: &mut Worksheet,
    name: &str,
    opts: &XlsxOptions,
    report: &mut DiffReport,
) {
    let (m_col, m_row) = master.highest_column_and_row();
    let (s_col, s_row) = sec.highest_column_and_row();
    let max_col = m_col.max(s_col);
    let max_row = m_row.max(s_row);
    if max_col == 0 || max_row == 0 {
        return;
    }

    for col in 1..=max_col {
        for row in 1..=max_row {
            let m = cell_text(master, col, row);
            let s = cell_text(sec, col, row);
            if m.trim().is_empty() && s.trim().is_empty() {
                continue;
            }
            let location = format!("{}!{}", name, coord_name(col, row));
            if m.trim() == s.trim() {
                continue;
            }
            if m.trim().is_empty() {
                let cell = sec.cell_mut((col, row));
                paint_cell(cell, &opts.mark, opts.style);
                report.push(location, Kind::OnlySecondary, "", s);
            } else if s.trim().is_empty() {
                if opts.insert_missing {
                    let mut c = Comment::default();
                    c.new_comment((col, row));
                    c.set_text_string(format!("【仅主文件有】{m}"));
                    sec.add_comments(c);
                }
                report.push(location, Kind::OnlyMaster, m, "");
            } else {
                let cell = sec.cell_mut((col, row));
                paint_cell(cell, &opts.mark, opts.style);
                report.push(location, Kind::Modified, m, s);
            }
        }
    }
}

fn cell_text(ws: &Worksheet, col: u32, row: u32) -> String {
    match ws.cell((col, row)) {
        Some(cell) => {
            let value = cell.value().to_string();
            if value.trim().is_empty() {
                let f = cell.formula();
                if f.is_empty() {
                    String::new()
                } else {
                    format!("={f}")
                }
            } else {
                value
            }
        }
        None => String::new(),
    }
}

fn paint_cell(cell: &mut Cell, color: &ColorSpec, style: StyleKind) {
    let st = cell.style_mut();
    if style.use_font() {
        let mut c = Color::default();
        c.set_argb_str(color.argb());
        st.font_mut().set_color(c);
    }
    if style.use_highlight() {
        st.set_background_color_solid(color.tint_argb());
    }
}

/// 列号转 Excel 列名（1 -> A, 27 -> AA）。
fn col_letter(mut col: u32) -> String {
    let mut out = String::new();
    while col > 0 {
        let rem = ((col - 1) % 26) as u8;
        out.insert(0, (b'A' + rem) as char);
        col = (col - 1) / 26;
    }
    if out.is_empty() {
        out.push('A');
    }
    out
}

fn coord_name(col: u32, row: u32) -> String {
    format!("{}{}", col_letter(col), row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters() {
        assert_eq!(col_letter(1), "A");
        assert_eq!(col_letter(26), "Z");
        assert_eq!(col_letter(27), "AA");
        assert_eq!(coord_name(28, 5), "AB5");
    }
}
