use std::ptr;
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits, HENHMETAFILE,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardOwner, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

pub const CF_BITMAP: u32 = 2;
pub const CF_METAFILEPICT: u32 = 3;
pub const CF_PALETTE: u32 = 9;
pub const CF_ENHMETAFILE: u32 = 14;

/// Registered format set on every clipboard the daemon writes.
pub const MARKER_FORMAT: &str = "BetterWmf.Marker";

/// OLE formats. Keeping them would make Word paste an embedded CAD object
/// instead of the rewritten picture.
const OLE_FORMATS: &[&str] = &[
    "Ole Private Data",
    "Embed Source",
    "Embedded Object",
    "Link Source",
    "Link Source Descriptor",
    "Object Descriptor",
    "ObjectLink",
    "OwnerLink",
    "Native",
    "DataObject",
];

const OPEN_ATTEMPTS: u32 = 8;
const MAX_ITEM_BYTES: usize = 64 << 20;

#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    #[error("clipboard is busy (another program has it open)")]
    Busy,
    #[error("GetEnhMetaFileBits failed")]
    GetBits,
    #[error("SetEnhMetaFileBits failed")]
    SetBits,
    #[error("EmptyClipboard failed")]
    Empty,
    #[error("SetClipboardData failed")]
    SetData,
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

/// Open the clipboard, retrying briefly: the program that just copied
/// often still holds it.
fn open(owner: HWND) -> Result<ClipboardGuard, ClipboardError> {
    for attempt in 0..OPEN_ATTEMPTS {
        if unsafe { OpenClipboard(owner) } != 0 {
            return Ok(ClipboardGuard);
        }
        if attempt + 1 < OPEN_ATTEMPTS {
            sleep(Duration::from_millis(15));
        }
    }
    Err(ClipboardError::Busy)
}

/// One memory-backed clipboard format.
#[derive(Clone, Debug)]
pub struct ClipItem {
    pub format: u32,
    /// Name of a registered format (id >= 0xC000).
    pub name: Option<String>,
    pub bytes: Vec<u8>,
}

impl ClipItem {
    pub fn is_registered(&self) -> bool {
        self.format >= 0xC000
    }

    pub fn is_ole(&self) -> bool {
        self.name
            .as_deref()
            .is_some_and(|n| OLE_FORMATS.iter().any(|o| o.eq_ignore_ascii_case(n)))
    }

    fn is_marker(&self) -> bool {
        self.name.as_deref() == Some(MARKER_FORMAT)
    }
}

/// Everything restorable from the clipboard at one moment.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub emf: Option<Vec<u8>>,
    /// Other formats in clipboard order (GDI-handle formats are skipped).
    pub items: Vec<ClipItem>,
    /// Number of `items` that came before the EMF.
    pub emf_index: usize,
}

impl Snapshot {
    /// The source program's own formats: registered, non-OLE.
    pub fn native_items(&self) -> Vec<ClipItem> {
        self.items
            .iter()
            .filter(|i| i.is_registered() && !i.is_ole() && !i.is_marker())
            .cloned()
            .collect()
    }
}

/// Read the current `CF_ENHMETAFILE` from the clipboard.
pub fn read_emf() -> Result<Option<Vec<u8>>, ClipboardError> {
    let _guard = open(ptr::null_mut())?;
    unsafe { read_emf_locked() }
}

unsafe fn read_emf_locked() -> Result<Option<Vec<u8>>, ClipboardError> {
    if IsClipboardFormatAvailable(CF_ENHMETAFILE) == 0 {
        return Ok(None);
    }
    let handle = GetClipboardData(CF_ENHMETAFILE);
    if handle.is_null() {
        return Ok(None);
    }
    let hemf = handle as HENHMETAFILE;
    let size = GetEnhMetaFileBits(hemf, 0, ptr::null_mut());
    if size == 0 {
        return Err(ClipboardError::GetBits);
    }
    let mut buf = vec![0u8; size as usize];
    let written = GetEnhMetaFileBits(hemf, size, buf.as_mut_ptr());
    if written == 0 {
        return Err(ClipboardError::GetBits);
    }
    buf.truncate(written as usize);
    Ok(Some(buf))
}

/// Read the EMF and, when there is one, every memory-backed format, so the
/// clipboard can be restored later. Other formats are only read when an EMF
/// exists (reading them makes the source program render them).
pub fn read_snapshot(owner: HWND) -> Result<Snapshot, ClipboardError> {
    let _guard = open(owner)?;
    unsafe {
        let emf = read_emf_locked()?;
        let mut snapshot = Snapshot {
            emf,
            ..Default::default()
        };
        if snapshot.emf.is_none() {
            return Ok(snapshot);
        }
        let mut format = 0u32;
        loop {
            format = EnumClipboardFormats(format);
            if format == 0 {
                break;
            }
            if format == CF_ENHMETAFILE {
                snapshot.emf_index = snapshot.items.len();
                continue;
            }
            if !is_memory_format(format) {
                continue;
            }
            if let Some(bytes) = read_global(format) {
                snapshot.items.push(ClipItem {
                    format,
                    name: format_name(format),
                    bytes,
                });
            }
        }
        Ok(snapshot)
    }
}

/// Formats whose clipboard handle is an HGLOBAL we can copy byte for byte.
/// The system re-synthesizes CF_METAFILEPICT/CF_BITMAP from EMF/DIB.
fn is_memory_format(format: u32) -> bool {
    !matches!(
        format,
        CF_BITMAP | CF_METAFILEPICT | CF_PALETTE | CF_ENHMETAFILE | 0x0080..=0x008F | 0x0200..=0x03FF
    )
}

unsafe fn read_global(format: u32) -> Option<Vec<u8>> {
    let h = GetClipboardData(format);
    if h.is_null() {
        return None;
    }
    let size = GlobalSize(h);
    if size == 0 || size > MAX_ITEM_BYTES {
        return None;
    }
    let p = GlobalLock(h) as *const u8;
    if p.is_null() {
        return None;
    }
    let bytes = std::slice::from_raw_parts(p, size).to_vec();
    GlobalUnlock(h);
    Some(bytes)
}

unsafe fn format_name(format: u32) -> Option<String> {
    if format < 0xC000 {
        return None;
    }
    let mut buf = [0u16; 256];
    let n = GetClipboardFormatNameW(format, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Replace the clipboard with `data` as `CF_ENHMETAFILE`, followed by the
/// `keep` formats, and set `marker` so the daemon recognizes its own write.
/// Returns the clipboard sequence number after the write.
pub fn write_emf(
    owner: HWND,
    data: &[u8],
    marker: u32,
    keep: &[ClipItem],
) -> Result<u32, ClipboardError> {
    unsafe {
        let hemf = SetEnhMetaFileBits(data.len() as u32, data.as_ptr());
        if hemf.is_null() {
            return Err(ClipboardError::SetBits);
        }
        let guard = match open(owner) {
            Ok(g) => g,
            Err(e) => {
                DeleteEnhMetaFile(hemf);
                return Err(e);
            }
        };
        if EmptyClipboard() == 0 {
            DeleteEnhMetaFile(hemf);
            return Err(ClipboardError::Empty);
        }
        // On success the system owns the HENHMETAFILE.
        if SetClipboardData(CF_ENHMETAFILE, hemf as HANDLE).is_null() {
            DeleteEnhMetaFile(hemf);
            return Err(ClipboardError::SetData);
        }
        for item in keep {
            if item.format != CF_ENHMETAFILE && item.format != marker {
                let _ = set_clipboard_bytes(item.format, &item.bytes);
            }
        }
        if marker != 0 {
            let _ = set_clipboard_bytes(marker, b"1");
        }
        drop(guard);
        Ok(GetClipboardSequenceNumber())
    }
}

/// Put a snapshot back, in its original format order. `Ole Private Data`
/// is left out so OLE rebuilds its view from the plain formats.
pub fn restore(owner: HWND, snapshot: &Snapshot, marker: u32) -> Result<u32, ClipboardError> {
    unsafe {
        let mut hemf: Option<HENHMETAFILE> = None;
        if let Some(d) = &snapshot.emf {
            let h = SetEnhMetaFileBits(d.len() as u32, d.as_ptr());
            if h.is_null() {
                return Err(ClipboardError::SetBits);
            }
            hemf = Some(h);
        }
        let guard = match open(owner) {
            Ok(g) => g,
            Err(e) => {
                if let Some(h) = hemf {
                    DeleteEnhMetaFile(h);
                }
                return Err(e);
            }
        };
        if EmptyClipboard() == 0 {
            if let Some(h) = hemf {
                DeleteEnhMetaFile(h);
            }
            return Err(ClipboardError::Empty);
        }
        for (i, item) in snapshot.items.iter().enumerate() {
            if i == snapshot.emf_index {
                if let Some(h) = hemf.take() {
                    put_emf(h);
                }
            }
            let private = item
                .name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case("Ole Private Data"));
            if !private && !item.is_marker() {
                let _ = set_clipboard_bytes(item.format, &item.bytes);
            }
        }
        if let Some(h) = hemf.take() {
            put_emf(h);
        }
        if marker != 0 {
            let _ = set_clipboard_bytes(marker, b"1");
        }
        drop(guard);
        Ok(GetClipboardSequenceNumber())
    }
}

unsafe fn put_emf(h: HENHMETAFILE) {
    if SetClipboardData(CF_ENHMETAFILE, h as HANDLE).is_null() {
        DeleteEnhMetaFile(h);
    }
}

pub fn register_format(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

pub fn has_format(format: u32) -> bool {
    format != 0 && unsafe { IsClipboardFormatAvailable(format) != 0 }
}

pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Executable name of the clipboard owner, lower-case (e.g. `acad.exe`).
pub fn clipboard_owner_process() -> Option<String> {
    unsafe {
        let hwnd = GetClipboardOwner();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(
            path.rsplit(['\\', '/'])
                .next()
                .unwrap_or(&path)
                .to_ascii_lowercase(),
        )
    }
}

unsafe fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> bool {
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
    if h.is_null() {
        return false;
    }
    let p = GlobalLock(h);
    if p.is_null() {
        GlobalFree(h);
        return false;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
    GlobalUnlock(h);

    if SetClipboardData(format, h as HANDLE).is_null() {
        GlobalFree(h);
        false
    } else {
        true
    }
}
