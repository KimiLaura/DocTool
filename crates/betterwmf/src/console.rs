//! Small console helpers so UTF-8 diagnostics render correctly in cmd.exe.

/// Switch the attached console to UTF-8 code page. Safe to call more than
/// once; does nothing when there is no console (e.g. output redirected).
#[cfg(windows)]
pub fn init() {
    use windows_sys::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
    unsafe {
        SetConsoleOutputCP(65001);
        SetConsoleCP(65001);
    }
}

#[cfg(not(windows))]
pub fn init() {}
