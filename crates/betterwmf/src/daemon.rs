//! Tray daemon: watches the clipboard and rewrites CAD EMFs.

use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use emf_core::{diagnose, is_mostly_raster, optimize, EmfFile, OptimizeReport};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
    NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::clipboard::{self, ClipboardError, Snapshot};
use crate::config::{log_line, parse_hotkey, Config, KeepFormats};
use crate::trim;

const WM_TRAYICON: u32 = WM_APP + 1;
const HOTKEY_ID: i32 = 1;
const TRAY_ID: u32 = 1;
const TIMER_AUTO: usize = 1;
const AUTO_RETRIES: u32 = 5;
const RETRY_MS: u32 = 150;

const ID_PROCESS: u32 = 1;
const ID_TOGGLE: u32 = 2;
const ID_TEXT_400: u32 = 3;
const ID_TEXT_600: u32 = 4;
const ID_TEXT_700: u32 = 5;
const ID_OPEN_CONFIG: u32 = 6;
const ID_RELOAD_CONFIG: u32 = 7;
const ID_QUIT: u32 = 8;
const ID_DIAG: u32 = 9;
const ID_UNDO: u32 = 10;
const ID_TEXT_800: u32 = 11;
const ID_ONLY_CAD: u32 = 12;
const ID_OPEN_LOG: u32 = 13;
const ID_KEEP_NATIVE: u32 = 14;
const ID_TRIM: u32 = 15;

/// "TaskbarCreated": sent when Explorer restarts; the tray icon must be re-added.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

struct AppState {
    hwnd: HWND,
    config: Config,
    /// Set when the config file could not be parsed: never overwrite it.
    config_error: Option<String>,
    marker: u32,
    /// Clipboard before our last write, for undo.
    undo: Option<Snapshot>,
    /// Clipboard sequence number right after our last write.
    last_write_seq: u32,
    retries: u32,
    tray: bool,
    raster_warned: bool,
}

#[derive(Debug)]
enum Outcome {
    NoEmf,
    AlreadyProcessed,
    NoChange,
    RasterSkipped,
    Processed(OptimizeReport),
}

impl Outcome {
    /// Short Chinese text for tray notifications.
    fn summary(&self) -> String {
        match self {
            Outcome::NoEmf => "剪贴板里没有 EMF 图形。".into(),
            Outcome::AlreadyProcessed => "这份内容已经处理过了。".into(),
            Outcome::NoChange => "无需修改。".into(),
            Outcome::RasterSkipped => {
                "已跳过：复制出来的是位图，后处理无法变清晰。请从 CAD 重新出图。".into()
            }
            Outcome::Processed(r) => {
                let mut s = format!(
                    "已处理：字体 {} 处，线条 {} 处，颜色 {} 处",
                    r.fonts_modified, r.pens_modified, r.colors_modified
                );
                if let Some((w, h)) = r.frame_mm {
                    s.push_str(&format!("，尺寸 {w:.0}×{h:.0} mm"));
                }
                s.push('。');
                s
            }
        }
    }

    fn is_warning(&self) -> bool {
        matches!(self, Outcome::NoEmf | Outcome::RasterSkipped)
    }
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Outcome::NoEmf => write!(f, "no EMF on clipboard"),
            Outcome::AlreadyProcessed => write!(f, "already processed"),
            Outcome::NoChange => write!(f, "no changes"),
            Outcome::RasterSkipped => write!(
                f,
                "skipped: EMF is mostly a bitmap (re-plot from AutoCAD for true vector)"
            ),
            Outcome::Processed(r) => {
                write!(
                    f,
                    "processed: fonts={} pens={} (rewritten {}, skipped {}) colors={} removed={}",
                    r.fonts_modified,
                    r.pens_modified,
                    r.pens_rewritten,
                    r.pens_skipped,
                    r.colors_modified,
                    r.records_removed
                )?;
                for note in &r.notes {
                    write!(f, "; {note}")?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug)]
enum ProcessError {
    Busy,
    Other(String),
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProcessError::Busy => write!(f, "clipboard is busy"),
            ProcessError::Other(s) => write!(f, "{s}"),
        }
    }
}

impl From<ClipboardError> for ProcessError {
    fn from(e: ClipboardError) -> Self {
        match e {
            ClipboardError::Busy => ProcessError::Busy,
            other => ProcessError::Other(other.to_string()),
        }
    }
}

struct Pipeline {
    outcome: Outcome,
    /// Sequence number of our write and the clipboard it replaced.
    write: Option<(u32, Snapshot)>,
}

fn finished(outcome: Outcome) -> Result<Pipeline, ProcessError> {
    Ok(Pipeline {
        outcome,
        write: None,
    })
}

/// Read → diagnose → rewrite → write back. Shared by the tray and `--once`.
fn run_pipeline(config: &Config, marker: u32, owner: HWND) -> Result<Pipeline, ProcessError> {
    if clipboard::has_format(marker) {
        return finished(Outcome::AlreadyProcessed);
    }
    let snapshot = clipboard::read_snapshot(owner)?;
    let Some(data) = snapshot.emf.as_deref() else {
        return finished(Outcome::NoEmf);
    };
    let mut file =
        EmfFile::parse(data).map_err(|e| ProcessError::Other(format!("invalid EMF: {e}")))?;
    if is_mostly_raster(&file) {
        return finished(Outcome::RasterSkipped);
    }
    let mut report = optimize(&mut file, &config.to_options());
    if config.trim_blank {
        let rendered = file.to_bytes();
        match trim::trim_blank(
            &mut file,
            &rendered,
            config.trim_margin_mm,
            config.frame_width_mm,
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
    if !report.changed {
        return finished(Outcome::NoChange);
    }
    let keep = match config.keep_formats {
        KeepFormats::EmfOnly => Vec::new(),
        KeepFormats::Native => snapshot.native_items(),
    };
    let seq = clipboard::write_emf(owner, &file.to_bytes(), marker, &keep)?;
    Ok(Pipeline {
        outcome: Outcome::Processed(report),
        write: Some((seq, snapshot)),
    })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copy `s` into a fixed UTF-16 buffer, truncating and NUL-terminating.
fn copy_wide(dst: &mut [u16], s: &str) {
    if dst.is_empty() {
        return;
    }
    let units: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..units.len()].copy_from_slice(&units);
    dst[units.len()] = 0;
}

/// Modal message box, used when there is no tray to talk through.
pub fn message_box(text: &str, warn: bool) {
    let t = wide(text);
    let c = wide("BetterWMF");
    let icon = if warn {
        MB_ICONWARNING
    } else {
        MB_ICONINFORMATION
    };
    unsafe {
        MessageBoxW(ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | icon);
    }
}

pub fn run(once: bool, no_tray: bool) -> Result<(), String> {
    let (config, config_error) = match Config::load_checked() {
        Ok(c) => (c, None),
        Err(e) => {
            log_line(&format!("config error: {e}"));
            (Config::default(), Some(e))
        }
    };
    let marker = clipboard::register_format(clipboard::MARKER_FORMAT);

    if once {
        if let Some(e) = &config_error {
            eprintln!("betterwmf: config error, using defaults: {e}");
        }
        let result = run_pipeline(&config, marker, ptr::null_mut()).map_err(|e| e.to_string())?;
        println!("{}", result.outcome);
        return Ok(());
    }

    let _mutex = match single_instance() {
        Ok(h) => h,
        Err(e) => {
            message_box(&e, false);
            return Ok(());
        }
    };

    let hotkey = config.hotkey.clone();
    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = wide("BetterWmfHiddenWindow");
    let window_title = wide("BetterWmf");
    let taskbar_created = wide("TaskbarCreated");
    TASKBAR_CREATED.store(
        unsafe { RegisterWindowMessageW(taskbar_created.as_ptr()) },
        Ordering::Relaxed,
    );

    unsafe {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: LoadIconW(ptr::null_mut(), IDI_APPLICATION),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            return Err("RegisterClassW failed".into());
        }

        // A normal (hidden) top-level window: message-only windows do not
        // receive the TaskbarCreated broadcast.
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("CreateWindowExW failed".into());
        }

        let state = Box::new(RefCell::new(AppState {
            hwnd,
            config,
            config_error,
            marker,
            undo: None,
            last_write_seq: 0,
            retries: 0,
            tray: !no_tray,
            raster_warned: false,
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        AddClipboardFormatListener(hwnd);
        if !no_tray {
            add_tray_icon(hwnd);
        }

        let mut notices: Vec<String> = Vec::new();
        if let Err(e) = register_hotkey(hwnd, &hotkey) {
            notices.push(e);
        }
        with_state(hwnd, |st| {
            if let Some(e) = &st.config_error {
                notices.push(format!(
                    "设置文件有误，已改用默认设置，菜单里的修改不会写入文件：{e}"
                ));
            }
            let (_, bad) = st.config.color_widths();
            if !bad.is_empty() {
                notices.push(format!(
                    "color_line_mm 里有无法识别的颜色：{}",
                    bad.join(", ")
                ));
            }
            for n in &notices {
                log_line(n);
            }
            if !notices.is_empty() {
                tell(st, &notices.join("\n"), true);
            }
        });
        log_line("started");

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let ret = GetMessageW(&mut msg, ptr::null_mut(), 0, 0);
            if ret <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    log_line("stopped");
    Ok(())
}

fn single_instance() -> Result<HANDLE, String> {
    let name = wide("Local\\BetterWmf.SingleInstance");
    let handle = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        return Err("CreateMutexW failed".into());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Err("BetterWMF 已经在运行了（见任务栏托盘）。".into());
    }
    Ok(handle)
}

unsafe fn register_hotkey(hwnd: HWND, spec: &str) -> Result<(), String> {
    let (mods, vk) = parse_hotkey(spec).map_err(|e| format!("快捷键设置 \"{spec}\" 无效：{e}"))?;
    if RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) == 0 {
        return Err(format!("快捷键 {spec} 注册失败，可能已被其他程序占用。"));
    }
    Ok(())
}

/// The state lives in a `RefCell` behind GWLP_USERDATA. Window procedures
/// can re-enter (modal loops), so every access uses `try_borrow*`, and no
/// borrow is held across a modal call such as `TrackPopupMenu`.
unsafe fn state_cell(hwnd: HWND) -> Option<&'static RefCell<AppState>> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<AppState>;
    if p.is_null() {
        None
    } else {
        Some(&*p)
    }
}

unsafe fn with_state(hwnd: HWND, f: impl FnOnce(&AppState)) {
    if let Some(cell) = state_cell(hwnd) {
        if let Ok(st) = cell.try_borrow() {
            f(&st);
        }
    }
}

/// Tray notification (if there is a tray). Informational messages respect
/// `notify`; warnings are always shown.
fn tell(st: &AppState, text: &str, warn: bool) {
    if st.tray && (warn || st.config.notify) {
        unsafe { balloon(st.hwnd, "BetterWMF", text, warn) };
    }
}

fn process_into(st: &mut AppState) -> Result<Outcome, ProcessError> {
    let p = run_pipeline(&st.config, st.marker, st.hwnd)?;
    if let Some((seq, snapshot)) = p.write {
        st.last_write_seq = seq;
        st.undo = Some(snapshot);
    }
    Ok(p.outcome)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            on_clipboard_update(hwnd);
            0
        }

        WM_TIMER => {
            if wparam == TIMER_AUTO {
                KillTimer(hwnd, TIMER_AUTO);
                on_auto_timer(hwnd);
            }
            0
        }

        WM_TRAYICON => {
            let event = (lparam as u32) & 0xFFFF;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_menu(hwnd);
            } else if event == WM_LBUTTONDBLCLK {
                manual_process(hwnd);
            }
            0
        }

        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID {
                manual_process(hwnd);
            }
            0
        }

        WM_COMMAND => {
            handle_command(hwnd, (wparam & 0xFFFF) as u32);
            0
        }

        WM_DESTROY => {
            KillTimer(hwnd, TIMER_AUTO);
            UnregisterHotKey(hwnd, HOTKEY_ID);
            RemoveClipboardFormatListener(hwnd);
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<AppState>;
            if !p.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state = Box::from_raw(p);
                let tray = state.try_borrow().map(|s| s.tray).unwrap_or(true);
                if tray {
                    remove_tray_icon(hwnd);
                }
                drop(state);
            }
            PostQuitMessage(0);
            0
        }

        _ => {
            let taskbar = TASKBAR_CREATED.load(Ordering::Relaxed);
            if taskbar != 0 && msg == taskbar {
                let mut tray = false;
                with_state(hwnd, |st| tray = st.tray);
                if tray {
                    add_tray_icon(hwnd);
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

/// A copy happened somewhere. Do not touch the clipboard yet: the source
/// program may still be writing it. Debounce with a timer instead.
unsafe fn on_clipboard_update(hwnd: HWND) {
    let Some(cell) = state_cell(hwnd) else {
        return;
    };
    let Ok(mut st) = cell.try_borrow_mut() else {
        SetTimer(hwnd, TIMER_AUTO, 200, None);
        return;
    };
    if !st.config.enabled {
        return;
    }
    if clipboard::sequence_number() == st.last_write_seq || clipboard::has_format(st.marker) {
        return; // our own write
    }
    st.retries = 0;
    let delay = st.config.debounce_ms.clamp(10, 2000);
    SetTimer(hwnd, TIMER_AUTO, delay, None);
}

unsafe fn on_auto_timer(hwnd: HWND) {
    let Some(cell) = state_cell(hwnd) else {
        return;
    };
    let Ok(mut st) = cell.try_borrow_mut() else {
        return;
    };
    if !st.config.enabled
        || clipboard::has_format(st.marker)
        || clipboard::sequence_number() == st.last_write_seq
    {
        return;
    }
    if st.config.only_autocad {
        match clipboard::clipboard_owner_process() {
            Some(name) if st.config.matches_source(&name) => {}
            _ => return,
        }
    }

    match process_into(&mut st) {
        Ok(outcome) => {
            log_line(&format!("auto: {outcome}"));
            if matches!(outcome, Outcome::RasterSkipped) {
                if !st.raster_warned {
                    st.raster_warned = true;
                    tell(&st, &outcome.summary(), true);
                }
            } else if st.config.notify_auto && matches!(outcome, Outcome::Processed(_)) {
                tell(&st, &outcome.summary(), false);
            }
        }
        Err(ProcessError::Busy) if st.retries < AUTO_RETRIES => {
            st.retries += 1;
            SetTimer(hwnd, TIMER_AUTO, RETRY_MS, None);
        }
        Err(e) => {
            log_line(&format!("auto: {e}"));
            tell(&st, &format!("处理失败：{e}"), true);
        }
    }
}

unsafe fn manual_process(hwnd: HWND) {
    let Some(cell) = state_cell(hwnd) else {
        return;
    };
    let Ok(mut st) = cell.try_borrow_mut() else {
        return;
    };
    match process_into(&mut st) {
        Ok(outcome) => {
            log_line(&format!("manual: {outcome}"));
            tell(&st, &outcome.summary(), outcome.is_warning());
        }
        Err(e) => {
            log_line(&format!("manual: {e}"));
            tell(&st, &format!("处理失败：{e}"), true);
        }
    }
}

unsafe fn handle_command(hwnd: HWND, id: u32) {
    // Commands that borrow the state themselves (or destroy the window)
    // must run without an outstanding borrow.
    match id {
        ID_PROCESS => return manual_process(hwnd),
        ID_DIAG => return dump_clipboard(hwnd),
        ID_OPEN_LOG => return open_path(&Config::log_path()),
        ID_QUIT => {
            DestroyWindow(hwnd);
            return;
        }
        _ => {}
    }

    let Some(cell) = state_cell(hwnd) else {
        return;
    };
    let Ok(mut st) = cell.try_borrow_mut() else {
        return;
    };
    match id {
        ID_UNDO => undo(&mut st),
        ID_TOGGLE => {
            st.config.enabled = !st.config.enabled;
            save_config(&st);
        }
        ID_TEXT_400 | ID_TEXT_600 | ID_TEXT_700 | ID_TEXT_800 => {
            let weight = match id {
                ID_TEXT_400 => 400,
                ID_TEXT_600 => 600,
                ID_TEXT_700 => 700,
                _ => 800,
            };
            st.config.text_weight = Some(weight);
            save_config(&st);
        }
        ID_ONLY_CAD => {
            st.config.only_autocad = !st.config.only_autocad;
            save_config(&st);
        }
        ID_TRIM => {
            st.config.trim_blank = !st.config.trim_blank;
            save_config(&st);
        }
        ID_KEEP_NATIVE => {
            st.config.keep_formats = match st.config.keep_formats {
                KeepFormats::EmfOnly => KeepFormats::Native,
                KeepFormats::Native => KeepFormats::EmfOnly,
            };
            save_config(&st);
        }
        ID_OPEN_CONFIG => {
            let path = Config::path();
            if !path.exists() && st.config_error.is_none() {
                let _ = st.config.save();
            }
            open_path(&path);
        }
        ID_RELOAD_CONFIG => reload_config(&mut st),
        _ => {}
    }
}

fn save_config(st: &AppState) {
    if st.config_error.is_some() {
        tell(
            st,
            "设置文件有误，这次修改只在本次运行中生效，没有写入文件。修好文件后点“重新加载设置”。",
            true,
        );
        return;
    }
    if let Err(e) = st.config.save() {
        log_line(&format!("save config failed: {e}"));
        tell(st, &format!("保存设置失败：{e}"), true);
    }
}

unsafe fn reload_config(st: &mut AppState) {
    match Config::load_checked() {
        Ok(c) => {
            let hotkey_changed = c.hotkey != st.config.hotkey;
            st.config = c;
            st.config_error = None;
            let mut text = "设置已重新加载。".to_string();
            if hotkey_changed {
                UnregisterHotKey(st.hwnd, HOTKEY_ID);
                if let Err(e) = register_hotkey(st.hwnd, &st.config.hotkey) {
                    log_line(&e);
                    text = e;
                }
            }
            let (_, bad) = st.config.color_widths();
            if !bad.is_empty() {
                text.push_str(&format!(
                    "\ncolor_line_mm 里有无法识别的颜色：{}",
                    bad.join(", ")
                ));
            }
            tell(st, &text, false);
        }
        Err(e) => {
            log_line(&format!("config error: {e}"));
            st.config_error = Some(e.clone());
            tell(st, &format!("设置文件有误，仍使用当前设置：{e}"), true);
        }
    }
}

fn undo(st: &mut AppState) {
    let Some(snapshot) = st.undo.take() else {
        tell(st, "没有可以撤销的处理。", false);
        return;
    };
    if clipboard::sequence_number() != st.last_write_seq {
        tell(st, "剪贴板已经换成别的内容了，无法撤销。", true);
        return;
    }
    // No marker: the restored original may be processed again on demand.
    match clipboard::restore(st.hwnd, &snapshot, 0) {
        Ok(seq) => {
            st.last_write_seq = seq;
            log_line("undo: original clipboard restored");
            tell(st, "已恢复原始剪贴板内容（可以粘回 CAD）。", false);
        }
        Err(e) => {
            log_line(&format!("undo failed: {e}"));
            tell(st, &format!("撤销失败：{e}"), true);
            st.undo = Some(snapshot);
        }
    }
}

unsafe fn append(menu: HMENU, flags: u32, id: u32, text: &str) {
    let w = wide(text);
    AppendMenuW(menu, flags, id as usize, w.as_ptr());
}

fn checked(on: bool) -> u32 {
    if on {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let Some(cell) = state_cell(hwnd) else {
        return;
    };
    // Copy what the menu needs, then release the borrow before the modal loop.
    let (enabled, weight, can_undo, only_cad, native, trim, config_error, hotkey) = {
        let Ok(st) = cell.try_borrow() else {
            return;
        };
        (
            st.config.enabled,
            st.config.text_weight,
            st.undo.is_some(),
            st.config.only_autocad,
            st.config.keep_formats == KeepFormats::Native,
            st.config.trim_blank,
            st.config_error.is_some(),
            st.config.hotkey.clone(),
        )
    };

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    append(
        menu,
        MF_STRING,
        ID_TOGGLE,
        if enabled {
            "暂停自动处理"
        } else {
            "启用自动处理"
        },
    );
    append(
        menu,
        MF_STRING,
        ID_PROCESS,
        &format!("处理当前剪贴板\t{hotkey}"),
    );
    append(menu, MF_STRING, ID_DIAG, "诊断当前剪贴板（打开报告）");
    append(
        menu,
        if can_undo {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        ID_UNDO,
        "撤销上一次处理（恢复原始内容）",
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    for (id, w, label) in [
        (ID_TEXT_400, 400, "文字加粗：关闭 (400)"),
        (ID_TEXT_600, 600, "文字加粗：半粗 (600)"),
        (ID_TEXT_700, 700, "文字加粗：粗 (700)"),
        (ID_TEXT_800, 800, "文字加粗：特粗 (800)"),
    ] {
        append(menu, checked(weight == Some(w)), id, label);
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    append(
        menu,
        checked(only_cad),
        ID_ONLY_CAD,
        "只处理 CAD 复制的内容",
    );
    append(menu, checked(trim), ID_TRIM, "自动裁掉空白边");
    append(
        menu,
        checked(native),
        ID_KEEP_NATIVE,
        "保留 CAD 原生格式（实验）",
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    append(menu, MF_STRING, ID_OPEN_CONFIG, "打开设置文件");
    append(menu, MF_STRING, ID_RELOAD_CONFIG, "重新加载设置");
    append(menu, MF_STRING, ID_OPEN_LOG, "打开日志");
    if config_error {
        append(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            "⚠ 设置文件有误，修改不会保存",
        );
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    append(menu, MF_STRING, ID_QUIT, "退出");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        ptr::null(),
    );
    // Recommended after tray menus so the menu closes reliably.
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    if cmd > 0 {
        handle_command(hwnd, cmd as u32);
    }
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
    copy_wide(&mut nid.szTip, "BetterWMF - AutoCAD 复制增强");
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn balloon(hwnd: HWND, title: &str, text: &str, warn: bool) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_INFO;
    copy_wide(&mut nid.szInfo, text);
    copy_wide(&mut nid.szInfoTitle, title);
    nid.dwInfoFlags = if warn { NIIF_WARNING } else { NIIF_INFO };
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn dump_clipboard(hwnd: HWND) {
    let result = (|| -> Result<PathBuf, String> {
        let data = clipboard::read_emf()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "剪贴板里没有 EMF（CF_ENHMETAFILE）".to_string())?;
        let file = EmfFile::parse(&data).map_err(|e| e.to_string())?;
        let report = diagnose(&file).to_text();
        std::fs::create_dir_all(Config::dir()).map_err(|e| e.to_string())?;
        let path = Config::dir().join("last-dump.txt");
        std::fs::write(&path, report).map_err(|e| e.to_string())?;
        Ok(path)
    })();

    match result {
        Ok(path) => open_path(&path),
        Err(e) => {
            log_line(&format!("dump failed: {e}"));
            with_state(hwnd, |st| tell(st, &format!("诊断失败：{e}"), true));
        }
    }
}

unsafe fn open_path(path: &Path) {
    let op = wide("open");
    let file: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    ShellExecuteW(
        ptr::null_mut(),
        op.as_ptr(),
        file.as_ptr(),
        ptr::null(),
        ptr::null(),
        SW_SHOWNORMAL,
    );
}
