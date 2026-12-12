use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use emf_core::{
    parse_hex_color, ColorOptions, FrameOptions, LineOptions, OptimizeOptions, TextOptions,
};
use serde::{Deserialize, Serialize};

/// `RegisterHotKey` modifier bits (winuser.h).
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

const LOG_MAX_BYTES: u64 = 1024 * 1024;

/// Marker files that switch to portable mode: put either one next to
/// `betterwmf.exe` and config/log stay in that folder.
const PORTABLE_MARKERS: [&str; 2] = ["betterwmf.portable", "BetterWmf.portable"];

fn portable_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BETTERWMF_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    PORTABLE_MARKERS
        .iter()
        .any(|marker| dir.join(marker).exists())
        .then(|| dir.to_path_buf())
}

/// Force portable mode for this process: keep config and log next to the
/// executable. Used by `betterwmf --portable`.
pub fn enable_portable() {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        std::env::set_var("BETTERWMF_DIR", dir);
    }
}

/// What else stays on the clipboard next to the rewritten EMF.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepFormats {
    /// Only the EMF. Word/WPS then paste it as a picture instead of an
    /// embedded CAD object.
    #[default]
    EmfOnly,
    /// Also keep the source program's own (non-OLE) formats, so pasting
    /// back into CAD keeps working. Experimental: some programs may prefer
    /// those formats over the EMF.
    Native,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// Only process copies from the programs in `source_processes`.
    pub only_autocad: bool,
    /// Executable name prefixes treated as CAD programs (`acad` matches
    /// `acad.exe` and `acadlt.exe`).
    pub source_processes: Vec<String>,
    /// Minimum GDI font weight (100..=1000). `null` leaves fonts unchanged.
    pub text_weight: Option<i32>,
    /// Multiplier for the existing font weight (applied before the minimum).
    pub text_scale: f32,
    /// Replace the font face (e.g. "SimHei"). `null` keeps it.
    pub text_face: Option<String>,
    /// Multiplier for all pen widths.
    pub line_scale: f32,
    /// Minimum line width on paper in millimetres (0 = off).
    pub min_line_mm: f32,
    /// Maximum line width on paper in millimetres (0 = off).
    pub max_line_mm: f32,
    /// Line width per pen colour, `"#RRGGBB": mm`, like a plot style table.
    pub color_line_mm: BTreeMap<String, f32>,
    pub white_to_black: bool,
    pub white_threshold: u8,
    /// Every stroke and text colour becomes black (monochrome.ctb).
    pub monochrome: bool,
    pub background_white: bool,
    pub strip_emf_plus: bool,
    /// Paste width in millimetres. `null` keeps the original size.
    pub frame_width_mm: Option<f32>,
    /// Crop blank margins (white background fills) before the final fit.
    pub trim_blank: bool,
    /// Blank margin kept around the drawing when trimming, in millimetres.
    pub trim_margin_mm: f32,
    pub keep_formats: KeepFormats,
    pub hotkey: String,
    /// Show tray notifications for manual actions.
    pub notify: bool,
    /// Also notify after every automatic processing.
    pub notify_auto: bool,
    /// Wait this long after a copy before reading the clipboard.
    pub debounce_ms: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            only_autocad: true,
            source_processes: ["acad", "zwcad", "gcad", "bricscad"]
                .into_iter()
                .map(String::from)
                .collect(),
            text_weight: Some(600),
            text_scale: 1.0,
            text_face: None,
            line_scale: 1.0,
            min_line_mm: 0.18,
            max_line_mm: 0.0,
            color_line_mm: BTreeMap::new(),
            white_to_black: true,
            white_threshold: 250,
            monochrome: false,
            background_white: true,
            strip_emf_plus: false,
            frame_width_mm: Some(160.0),
            trim_blank: true,
            trim_margin_mm: 1.0,
            keep_formats: KeepFormats::EmfOnly,
            hotkey: "Ctrl+Shift+B".to_string(),
            notify: true,
            notify_auto: false,
            debounce_ms: 120,
        }
    }
}

impl Config {
    /// Folder for `config.json`, the log and diagnostic dumps.
    ///
    /// Order: `BETTERWMF_DIR` (set by `--portable`), then the executable's
    /// folder when a portable marker file sits next to it, then
    /// `%APPDATA%\BetterWmf`.
    pub fn dir() -> PathBuf {
        if let Some(dir) = portable_dir() {
            return dir;
        }
        dirs::config_dir()
            .or_else(dirs::data_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("BetterWmf")
    }

    pub fn path() -> PathBuf {
        Self::dir().join("config.json")
    }

    pub fn log_path() -> PathBuf {
        Self::dir().join("betterwmf.log")
    }

    /// Parse JSON; tolerates the UTF-8 BOM Notepad likes to add.
    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
    }

    /// Load the config file. A missing file gives the defaults; a broken
    /// one is an error, so callers can avoid overwriting it.
    pub fn load_checked() -> Result<Self, String> {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(s) => Self::from_json(&s).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn load() -> Self {
        Self::load_checked().unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = Self::dir();
        std::fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(self)?;
        // Write-then-rename so a crash never leaves a half-written file.
        let tmp = dir.join("config.json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, Self::path())
    }

    /// Does an executable name (e.g. `acad.exe`) belong to a CAD program?
    pub fn matches_source(&self, exe: &str) -> bool {
        let exe = exe.to_ascii_lowercase();
        let stem = exe.trim_end_matches(".exe");
        self.source_processes.iter().any(|p| {
            let p = p.trim().to_ascii_lowercase();
            let p = p.trim_end_matches(".exe");
            !p.is_empty() && stem.starts_with(p)
        })
    }

    /// Parsed `color_line_mm`, plus the keys that are not valid colours.
    pub fn color_widths(&self) -> (Vec<(u32, f32)>, Vec<String>) {
        let mut ok = Vec::new();
        let mut bad = Vec::new();
        for (key, mm) in &self.color_line_mm {
            match parse_hex_color(key) {
                Some(c) if *mm > 0.0 => ok.push((c, *mm)),
                _ => bad.push(key.clone()),
            }
        }
        (ok, bad)
    }

    pub fn to_options(&self) -> OptimizeOptions {
        OptimizeOptions {
            text: TextOptions {
                weight: self.text_weight,
                scale: self.text_scale,
                quality: None,
                face: self.text_face.clone().filter(|s| !s.trim().is_empty()),
            },
            lines: LineOptions {
                scale: self.line_scale,
                min_mm: self.min_line_mm,
                max_mm: self.max_line_mm,
                force_geometric: false,
                by_color: self.color_widths().0,
            },
            colors: ColorOptions {
                white_to_black: self.white_to_black,
                white_threshold: self.white_threshold,
                target: 0,
                background_white: self.background_white,
                white_brushes: false,
                monochrome: self.monochrome,
            },
            frame: FrameOptions {
                width_mm: self.frame_width_mm,
            },
            strip_emf_plus: self.strip_emf_plus,
        }
    }
}

/// Parse `Ctrl+Shift+B` style hotkeys into `(modifiers, virtual key)`.
/// `MOD_NOREPEAT` is always added.
pub fn parse_hotkey(spec: &str) -> Result<(u32, u32), String> {
    let mut mods = 0u32;
    let mut vk = None;
    for part in spec.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "alt" => mods |= MOD_ALT,
            "win" | "super" => mods |= MOD_WIN,
            key => {
                if vk.is_some() {
                    return Err(format!("more than one key in '{spec}'"));
                }
                vk = Some(parse_key(key).ok_or_else(|| format!("unknown key '{part}'"))?);
            }
        }
    }
    let vk = vk.ok_or("hotkey has no key")?;
    if mods == 0 {
        return Err("hotkey needs at least one modifier (Ctrl/Shift/Alt/Win)".into());
    }
    Ok((mods | MOD_NOREPEAT, vk))
}

fn parse_key(key: &str) -> Option<u32> {
    let b = key.as_bytes();
    if b.len() == 1 {
        let c = b[0];
        if c.is_ascii_lowercase() {
            return Some(c.to_ascii_uppercase() as u32);
        }
        if c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x6F + n); // VK_F1 = 0x70
        }
    }
    match key {
        "space" => Some(0x20),
        "insert" | "ins" => Some(0x2D),
        "pause" => Some(0x13),
        _ => None,
    }
}

/// Append a timestamped line to the log, rotating it at 1 MiB.
pub fn log_line(msg: &str) {
    let dir = Config::dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = Config::log_path();
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > LOG_MAX_BYTES {
            let old = dir.join("betterwmf.log.1");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&path, &old);
        }
    }
    let line = format!("[{}] {msg}\n", timestamp());
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(windows)]
fn timestamp() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(
            parse_hotkey("Ctrl+Shift+B"),
            Ok((MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 0x42))
        );
        assert_eq!(parse_hotkey("alt + f2"), Ok((MOD_ALT | MOD_NOREPEAT, 0x71)));
        assert_eq!(parse_hotkey("Win+1"), Ok((MOD_WIN | MOD_NOREPEAT, 0x31)));
        assert!(parse_hotkey("B").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Ctrl+A+B").is_err());
        assert!(parse_hotkey("Ctrl+Enter").is_err());
    }

    #[test]
    fn source_matching() {
        let c = Config::default();
        assert!(c.matches_source("acad.exe"));
        assert!(c.matches_source("ACADLT.EXE"));
        assert!(c.matches_source("zwcad.exe"));
        assert!(!c.matches_source("notepad.exe"));
        assert!(!c.matches_source("winword.exe"));
    }

    #[test]
    fn config_tolerates_bom_and_missing_fields() {
        let c = Config::from_json("\u{feff}{\"text_weight\": 700}").unwrap();
        assert_eq!(c.text_weight, Some(700));
        assert_eq!(c.frame_width_mm, Some(160.0));
        assert!(Config::from_json("{ broken").is_err());
    }

    #[test]
    fn config_roundtrips() {
        let mut c = Config::default();
        c.color_line_mm.insert("#FF0000".into(), 0.35);
        c.color_line_mm.insert("nope".into(), 0.2);
        c.keep_formats = KeepFormats::Native;
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains("\"native\""));
        let back = Config::from_json(&json).unwrap();
        assert_eq!(back.keep_formats, KeepFormats::Native);
        let (ok, bad) = back.color_widths();
        assert_eq!(ok, vec![(0x0000_00FF, 0.35)]);
        assert_eq!(bad, vec!["nope".to_string()]);
        assert_eq!(back.to_options().lines.by_color.len(), 1);
    }
}
