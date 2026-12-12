// Release builds are GUI-subsystem so double-clicking starts silently in the
// tray; debug builds keep a console for logs and `--once` output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clap::Parser;

#[derive(Parser)]
#[command(
    name = "betterwmf",
    version,
    about = "Keep AutoCAD clipboard EMFs crisp in Word/WPS"
)]
struct Args {
    /// Process the current clipboard once, then exit.
    #[arg(long)]
    once: bool,
    /// Do not create a tray icon (debugging).
    #[arg(long)]
    no_tray: bool,
    /// Keep config and log next to the executable (portable mode).
    #[arg(long)]
    portable: bool,
}

fn main() {
    betterwmf::console::init();
    let args = Args::parse();
    if args.portable {
        betterwmf::config::enable_portable();
    }

    #[cfg(windows)]
    {
        if let Err(e) = betterwmf::daemon::run(args.once, args.no_tray) {
            eprintln!("betterwmf: {e}");
            if !args.once {
                // Release builds have no console: say it where it can be seen.
                betterwmf::daemon::message_box(&format!("BetterWMF 启动失败：{e}"), true);
            }
            std::process::exit(1);
        }
    }

    #[cfg(not(windows))]
    {
        let _ = args;
        eprintln!("betterwmf is Windows-only");
        std::process::exit(1);
    }
}
