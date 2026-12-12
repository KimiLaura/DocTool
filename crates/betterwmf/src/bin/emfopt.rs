use std::path::{Path, PathBuf};
use std::ptr;

use betterwmf::{clipboard, render};
use clap::Parser;
use emf_core::{
    diagnose, optimize, parse_hex_color, ColorOptions, EmfFile, FrameOptions, LineOptions,
    OptimizeOptions, TextOptions,
};

#[derive(Parser)]
#[command(
    name = "emfopt",
    version,
    about = "Rewrite an EMF for Word/WPS: text weight, pen widths, colors, paste size"
)]
struct Args {
    /// Input EMF file. Omit to read the clipboard.
    input: Option<PathBuf>,
    /// Output EMF file. Defaults to `<input>.better.emf`.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Read CF_ENHMETAFILE from the clipboard.
    #[arg(long)]
    clipboard: bool,
    /// Write the result back to the clipboard.
    #[arg(long)]
    write_back: bool,
    /// With --write-back: keep the source program's own (non-OLE) formats.
    #[arg(long)]
    keep_native: bool,
    /// Do not set the BetterWmf marker (useful for testing the daemon).
    #[arg(long)]
    no_marker: bool,
    /// Render the result to a PNG.
    #[arg(long)]
    preview: Option<PathBuf>,
    /// Render original and result side by side to a PNG.
    #[arg(long)]
    compare: Option<PathBuf>,
    /// Preview width in pixels (default 1600).
    #[arg(long)]
    preview_width: Option<u32>,
    /// Minimum GDI font weight (100..=1000); heavier fonts are kept.
    #[arg(long)]
    text_weight: Option<i32>,
    /// Multiply the existing font weight (1.0 = unchanged).
    #[arg(long, default_value_t = 1.0)]
    text_scale: f32,
    /// Font quality: default, draft, proof, antialiased, cleartype.
    #[arg(long)]
    text_quality: Option<String>,
    /// Override the font face (e.g. "Arial" or "SimSun").
    #[arg(long)]
    text_face: Option<String>,
    /// Multiply all pen widths (1.0 = unchanged).
    #[arg(long, default_value_t = 1.0)]
    line_scale: f32,
    /// Minimum line width on paper in millimetres (0 = off).
    #[arg(long, default_value_t = 0.0)]
    min_line_mm: f32,
    /// Maximum line width on paper in millimetres (0 = off).
    #[arg(long, default_value_t = 0.0)]
    max_line_mm: f32,
    /// Line width for one pen colour, e.g. `FF0000=0.35` (repeatable).
    #[arg(long, value_name = "RRGGBB=MM")]
    color_line_mm: Vec<String>,
    /// Convert cosmetic pens to geometric even when the width stays 1 px.
    #[arg(long)]
    force_geometric: bool,
    /// Do not map near-white strokes/text to black.
    #[arg(long)]
    no_white_to_black: bool,
    /// RGB threshold for "white" (0..=255).
    #[arg(long, default_value_t = 250)]
    white_threshold: u8,
    /// Map every stroke and text colour to black (like monochrome.ctb).
    #[arg(long)]
    monochrome: bool,
    /// Do not turn a black background colour into white.
    #[arg(long)]
    no_background_white: bool,
    /// Remove EMF+ comments, forcing the plain-GDI fallback.
    #[arg(long)]
    strip_emf_plus: bool,
    /// Paste width in millimetres (aspect ratio and content preserved).
    #[arg(long)]
    frame_width_mm: Option<f32>,
    /// Crop blank margins (white background fills) before fitting.
    #[arg(long)]
    trim_blank: bool,
    /// Blank margin kept when trimming, in millimetres (default 1.0).
    #[arg(long, default_value_t = 1.0)]
    trim_margin_mm: f32,
    /// Print the input diagnostics before optimizing.
    #[arg(long)]
    dump: bool,
    /// Do not print the JSON report.
    #[arg(long)]
    quiet: bool,
}

fn fail(msg: &str) -> ! {
    eprintln!("emfopt: {msg}");
    std::process::exit(1);
}

fn main() {
    betterwmf::console::init();
    let args = Args::parse();

    let quality = match args.text_quality.as_deref().map(parse_quality) {
        Some(Some(q)) => Some(q),
        Some(None) => fail("unknown --text-quality value"),
        None => None,
    };
    let by_color = parse_color_widths(&args.color_line_mm).unwrap_or_else(|e| fail(&e));

    let from_clipboard = args.clipboard || args.input.is_none();
    if from_clipboard
        && !args.write_back
        && args.output.is_none()
        && args.preview.is_none()
        && args.compare.is_none()
        && !args.dump
    {
        fail("reading the clipboard but nothing would be saved: add --write-back, -o <file>, --preview or --compare");
    }

    let (data, snapshot) = if from_clipboard {
        if args.write_back && args.keep_native {
            let snap =
                clipboard::read_snapshot(ptr::null_mut()).unwrap_or_else(|e| fail(&e.to_string()));
            let Some(d) = snap.emf.clone() else {
                fail("clipboard has no CF_ENHMETAFILE")
            };
            (d, Some(snap))
        } else {
            let d = clipboard::read_emf()
                .unwrap_or_else(|e| fail(&e.to_string()))
                .unwrap_or_else(|| fail("clipboard has no CF_ENHMETAFILE"));
            (d, None)
        }
    } else {
        let path = args
            .input
            .as_deref()
            .unwrap_or_else(|| fail("no input file"));
        let d = std::fs::read(path).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
        (d, None)
    };

    let mut file = EmfFile::parse(&data).unwrap_or_else(|e| fail(&format!("invalid EMF: {e}")));
    let original_header = file.header.clone();

    if args.dump {
        print!("{}", diagnose(&file).to_text());
        println!();
    }

    let opts = OptimizeOptions {
        text: TextOptions {
            weight: args.text_weight,
            scale: args.text_scale,
            quality,
            face: args.text_face.clone(),
        },
        lines: LineOptions {
            scale: args.line_scale,
            min_mm: args.min_line_mm,
            max_mm: args.max_line_mm,
            force_geometric: args.force_geometric,
            by_color,
        },
        colors: ColorOptions {
            white_to_black: !args.no_white_to_black,
            white_threshold: args.white_threshold,
            target: 0,
            background_white: !args.no_background_white,
            white_brushes: false,
            monochrome: args.monochrome,
        },
        frame: FrameOptions {
            width_mm: args.frame_width_mm,
        },
        strip_emf_plus: args.strip_emf_plus,
    };

    let mut report = optimize(&mut file, &opts);
    if args.trim_blank {
        let rendered = file.to_bytes();
        match betterwmf::trim::trim_blank(
            &mut file,
            &rendered,
            args.trim_margin_mm,
            args.frame_width_mm,
        ) {
            Ok(t) if t.cropped => {
                report.changed = true;
                report.frame_mm = Some(t.frame_mm);
                report.notes.push(format!("裁剪空白后放大 ×{:.2}", t.zoom));
            }
            Ok(_) => {}
            Err(e) => report.notes.push(format!("未裁剪空白：{e}")),
        }
    }
    let out = file.to_bytes();

    if args.write_back {
        let marker = if args.no_marker {
            0
        } else {
            clipboard::register_format(clipboard::MARKER_FORMAT)
        };
        let keep = snapshot.map(|s| s.native_items()).unwrap_or_default();
        if let Err(e) = clipboard::write_emf(ptr::null_mut(), &out, marker, &keep) {
            fail(&format!("clipboard write failed: {e}"));
        }
        println!("wrote clipboard");
    }

    if let Some(output) = &args.output {
        if let Err(e) = std::fs::write(output, &out) {
            fail(&format!("{}: {e}", output.display()));
        }
        println!("wrote {}", output.display());
    } else if !from_clipboard {
        if let Some(input) = &args.input {
            let output = default_output(input);
            if let Err(e) = std::fs::write(&output, &out) {
                fail(&format!("{}: {e}", output.display()));
            }
            println!("wrote {}", output.display());
        }
    }

    let width = args.preview_width.unwrap_or(1600);
    if let Some(preview) = &args.preview {
        let (w, h) = render::preview_size(&file.header, width);
        match render::render_emf_to_png(&out, w, h, preview) {
            Ok(()) => println!("preview {}", preview.display()),
            Err(e) => eprintln!("emfopt: preview failed: {e}"),
        }
    }
    if let Some(compare) = &args.compare {
        let (w0, h0) = render::preview_size(&original_header, width);
        let (w1, h1) = render::preview_size(&file.header, width);
        let result = render::render_emf(&data, w0, h0).and_then(|before| {
            let after = render::render_emf(&out, w1, h1)?;
            render::side_by_side(&before, &after)
                .save(compare)
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => println!(
                "compare {} (left: original, right: result)",
                compare.display()
            ),
            Err(e) => eprintln!("emfopt: compare failed: {e}"),
        }
    }

    if !args.quiet {
        match serde_json::to_string_pretty(&report) {
            Ok(s) => println!("{s}"),
            Err(_) => println!("{report:?}"),
        }
    }
}

fn parse_color_widths(items: &[String]) -> Result<Vec<(u32, f32)>, String> {
    items
        .iter()
        .map(|item| {
            let (color, mm) = item
                .split_once('=')
                .ok_or_else(|| format!("--color-line-mm '{item}': expected RRGGBB=MM"))?;
            let color = parse_hex_color(color)
                .ok_or_else(|| format!("--color-line-mm '{item}': bad colour"))?;
            let mm: f32 = mm
                .trim()
                .parse()
                .map_err(|_| format!("--color-line-mm '{item}': bad width"))?;
            if mm <= 0.0 || !mm.is_finite() {
                return Err(format!("--color-line-mm '{item}': width must be > 0"));
            }
            Ok((color, mm))
        })
        .collect()
}

fn default_output(input: &Path) -> PathBuf {
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    input.with_file_name(format!("{stem}.better.emf"))
}

fn parse_quality(s: &str) -> Option<u8> {
    match s.to_ascii_lowercase().as_str() {
        "default" => Some(0),
        "draft" => Some(1),
        "proof" => Some(2),
        "antialiased" => Some(4),
        "cleartype" => Some(5),
        _ => None,
    }
}
