//! 差异明细报告（Markdown）。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::diff::Kind;

#[derive(Debug, Clone)]
pub struct Entry {
    pub location: String,
    pub kind: Kind,
    pub master: String,
    pub secondary: String,
}

#[derive(Debug, Clone, Default)]
pub struct DiffReport {
    pub master_path: PathBuf,
    pub secondary_path: PathBuf,
    pub output_path: PathBuf,
    pub entries: Vec<Entry>,
}

impl DiffReport {
    pub fn new(
        master: impl AsRef<Path>,
        secondary: impl AsRef<Path>,
        output: impl AsRef<Path>,
    ) -> Self {
        Self {
            master_path: master.as_ref().to_path_buf(),
            secondary_path: secondary.as_ref().to_path_buf(),
            output_path: output.as_ref().to_path_buf(),
            entries: Vec::new(),
        }
    }

    pub fn push(
        &mut self,
        location: impl Into<String>,
        kind: Kind,
        master: impl Into<String>,
        secondary: impl Into<String>,
    ) {
        self.entries.push(Entry {
            location: location.into(),
            kind,
            master: master.into(),
            secondary: secondary.into(),
        });
    }

    /// (修改数, 仅主文件数, 仅副文件数)
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut modified = 0;
        let mut only_master = 0;
        let mut only_secondary = 0;
        for e in &self.entries {
            match e.kind {
                Kind::Modified => modified += 1,
                Kind::OnlyMaster => only_master += 1,
                Kind::OnlySecondary => only_secondary += 1,
                Kind::Same => {}
            }
        }
        (modified, only_master, only_secondary)
    }

    pub fn summary(&self) -> String {
        let (m, om, os) = self.counts();
        format!("不同 {m} 处，仅主文件有 {om} 处，仅副文件有 {os} 处")
    }

    pub fn to_markdown(&self) -> String {
        let mut md = String::new();
        let _ = writeln!(md, "# DocTool 差异报告\n");
        let _ = writeln!(md, "- 主文件（范本）：`{}`", self.master_path.display());
        let _ = writeln!(
            md,
            "- 副文件（被比对，已另存副本）：`{}`",
            self.secondary_path.display()
        );
        let _ = writeln!(md, "- 输出文件：`{}`", self.output_path.display());
        let _ = writeln!(md, "- 总计：{}\n", self.summary());

        let _ = writeln!(md, "| # | 位置 | 类型 | 主文件内容 | 副文件内容 |");
        let _ = writeln!(md, "|---|---|---|---|---|");
        for (i, e) in self.entries.iter().enumerate() {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} |",
                i + 1,
                escape(&e.location),
                kind_label(e.kind),
                escape(&truncate(&e.master, 300)),
                escape(&truncate(&e.secondary, 300)),
            );
        }
        md
    }

    pub fn write_markdown(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        std::fs::write(path, self.to_markdown())
    }
}

pub fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Same => "一致",
        Kind::Modified => "内容不同",
        Kind::OnlyMaster => "仅主文件有",
        Kind::OnlySecondary => "仅副文件有",
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace('\n', "<br>")
        .replace('\r', "<br>")
}
