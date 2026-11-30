use std::path::PathBuf;

use anyhow::{Result, anyhow};
use clap::Parser;

use doctool::color::{ColorSpec, StyleKind};
use doctool::diff::Granularity;
use doctool::{default_output, default_report, run};

/// 两份文档（docx / xlsx / pdf）比对：以主文件为范本，复制副文件并标出所有差异。
#[derive(Debug, Parser)]
#[command(name = "doctool", version, about, long_about = None)]
struct Cli {
    /// 主文件（范本）
    #[arg(long)]
    master: PathBuf,

    /// 副文件（输出的是它的副本）
    #[arg(long)]
    secondary: PathBuf,

    /// 输出路径，默认 <副文件名>_marked.<扩展名>
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// 差异标记颜色：red / green / blue / yellow / orange / purple / cyan / gray
    #[arg(long, default_value = "red", value_parser = parse_color)]
    color: ColorSpec,

    /// “仅主文件有”提示的颜色
    #[arg(long = "missing-color", default_value = "green", value_parser = parse_color)]
    missing_color: ColorSpec,

    /// 标记方式：highlight（底纹）/ font（字体颜色）/ both
    #[arg(long, default_value = "both", value_parser = parse_style)]
    style: StyleKind,

    /// 对比粒度：token（只标不同词句）/ block（整段标）
    #[arg(long, default_value = "token", value_parser = parse_granularity)]
    granularity: Granularity,

    /// 不插入“仅主文件有”的提示（默认会插入：Word 增加段落、Excel 增加批注、PDF 增加便签）
    #[arg(long)]
    no_insert_missing: bool,

    /// 不生成 Markdown 差异报告
    #[arg(long)]
    no_report: bool,

    /// 指定 Markdown 报告路径
    #[arg(long)]
    report: Option<PathBuf>,
}

fn parse_color(s: &str) -> Result<ColorSpec, String> {
    ColorSpec::parse(s)
}

fn parse_style(s: &str) -> Result<StyleKind, String> {
    s.parse()
}

fn parse_granularity(s: &str) -> Result<Granularity, String> {
    s.parse()
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let output = cli
        .output
        .clone()
        .unwrap_or_else(|| default_output(&cli.secondary));

    if output == cli.secondary {
        return Err(anyhow!("输出路径不能与副文件相同，以免覆盖原文件"));
    }

    let report = run(
        &cli.master,
        &cli.secondary,
        &output,
        &cli.color,
        &cli.missing_color,
        cli.style,
        cli.granularity,
        !cli.no_insert_missing,
    )?;

    println!("主文件（范本）: {}", cli.master.display());
    println!("副文件        : {}", cli.secondary.display());
    println!("输出副本      : {}", output.display());

    let (modified, only_master, only_secondary) = report.counts();
    println!(
        "差异汇总      : 内容不同 {modified} 处 / 仅主文件有 {only_master} 处 / 仅副文件有 {only_secondary} 处"
    );

    if !cli.no_report {
        let report_path = cli
            .report
            .clone()
            .unwrap_or_else(|| default_report(&output));
        report.write_markdown(&report_path)?;
        println!("差异报告      : {}", report_path.display());
    }

    Ok(())
}
