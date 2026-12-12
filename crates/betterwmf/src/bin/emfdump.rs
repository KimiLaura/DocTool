use std::path::PathBuf;

use clap::Parser;
use emf_core::{diagnose, EmfFile};

#[derive(Parser)]
#[command(
    name = "emfdump",
    version,
    about = "Dump EMF records and diagnose text/pen structure"
)]
struct Args {
    /// EMF file. Omit to read the clipboard.
    file: Option<PathBuf>,
    /// Read CF_ENHMETAFILE from the clipboard.
    #[arg(long)]
    clipboard: bool,
    /// Emit JSON instead of human-readable text.
    #[arg(long)]
    json: bool,
    /// Also list every record (index, type, size).
    #[arg(long)]
    list: bool,
    /// Write the report to a UTF-8 file (avoids console code-page issues).
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() {
    betterwmf::console::init();
    let args = Args::parse();
    let data = match read_input(&args) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("emfdump: {e}");
            std::process::exit(1);
        }
    };
    let file = match EmfFile::parse(&data) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("emfdump: invalid EMF: {e}");
            std::process::exit(1);
        }
    };
    let diag = diagnose(&file);
    let mut text = if args.json {
        match serde_json::to_string_pretty(&diag) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("emfdump: {e}");
                std::process::exit(1);
            }
        }
    } else {
        diag.to_text()
    };

    if args.list && !args.json {
        text.push_str("\n-- records --\n");
        for (i, r) in file.records.iter().enumerate() {
            text.push_str(&format!("  #{i:<6} {:<28} {:>8} bytes\n", r.name(), r.size));
        }
    }

    if let Some(out) = &args.out {
        if let Err(e) = std::fs::write(out, &text) {
            eprintln!("emfdump: {}: {e}", out.display());
            std::process::exit(1);
        }
        println!("wrote {}", out.display());
    } else {
        print!("{text}");
    }
}

fn read_input(args: &Args) -> Result<Vec<u8>, String> {
    match args.file.as_deref() {
        Some(path) if !args.clipboard => std::fs::read(path).map_err(|e| e.to_string()),
        _ => betterwmf::clipboard::read_emf()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "clipboard has no CF_ENHMETAFILE".to_string()),
    }
}
