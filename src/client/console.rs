//! The console window of Windows 10, which crashes when its size changes, in two ways:
//! - In the alternate screen, when that leaves the cursor outside (microsoft/terminal#4308). So
//!   show a screen buffer of our own instead, and move the cursor before that shrinks.
//! - When the right half of a wide character is there without the left one. That is what changes
//!   leave behind where the text has moved meanwhile. So paint all of a frame, and in one call:
//!   the size does not change during one.
use std::io::{Result, Write};

pub use imp::{enter, leave, size};

/// Writes a frame to the terminal.
pub fn write(out: &mut impl Write, frame: &[u8]) -> Result<()> {
    match imp::write(frame) {
        Some(r) => r,
        None => out.write_all(frame).and_then(|_| out.flush()),
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn enter() -> bool {
        false
    }
    pub fn leave() -> bool {
        false
    }
    pub fn size() -> Option<(u16, u16)> {
        None
    }
    pub fn write(_: &[u8]) -> Option<std::io::Result<()>> {
        None
    }
}

#[cfg(windows)]
mod imp {
    use std::io::{Error, Result};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicPtr, Ordering};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    use windows_sys::Win32::System::Console::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, IsWindowVisible};

    /// Our buffer, and the one that was there before.
    static OWN: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
    static WAS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

    /// Whether we are in such a window, not in a terminal. Build 26100 is the oldest one that has
    /// been seen to survive.
    fn fragile() -> bool {
        let old = sysinfo::System::kernel_version().and_then(|v| v.parse::<u32>().ok()).is_some_and(|build| build < 26100);
        let mut class = [0u16; 32];
        let (n, visible) = unsafe {
            let window = GetConsoleWindow();
            (GetClassNameW(window, class.as_mut_ptr(), class.len() as i32), IsWindowVisible(window) != 0)
        };
        old && visible && String::from_utf16_lossy(&class[..n.max(0) as usize]) == "ConsoleWindowClass"
    }

    /// Shows a buffer of our own if that is needed.
    pub fn enter() -> bool {
        if !fragile() {
            return false;
        }
        unsafe {
            let own = CreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), CONSOLE_TEXTMODE_BUFFER, null());
            if own == INVALID_HANDLE_VALUE {
                return false;
            }
            let mode = ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            if SetConsoleMode(own, mode) == 0 || SetConsoleActiveScreenBuffer(own) == 0 {
                CloseHandle(own);
                return false;
            }
            WAS.store(GetStdHandle(STD_OUTPUT_HANDLE), Ordering::SeqCst);
            OWN.store(own, Ordering::SeqCst);
            SetStdHandle(STD_OUTPUT_HANDLE, own);
        }
        size();
        true
    }

    /// Shows what was there before, in a window of the size it has now.
    pub fn leave() -> bool {
        let own = OWN.swap(null_mut(), Ordering::SeqCst);
        if own.is_null() {
            return false;
        }
        unsafe {
            let was = WAS.load(Ordering::SeqCst);
            if let (Some(i), Some(now)) = (info(was), info(own)) {
                let (w, h) = (now.srWindow.Right - now.srWindow.Left + 1, now.srWindow.Bottom - now.srWindow.Top + 1);
                SetConsoleScreenBufferSize(was, COORD { X: i.dwSize.X.max(w), Y: i.dwSize.Y.max(h) });
                // That wraps the lines anew, which moves the cursor.
                let i = info(was).unwrap_or(i);
                // Where it was, but with the cursor in it.
                let start = |old: i16, cursor: i16, len: i16, all: i16| old.max(cursor - len + 1).min(cursor).min(all - len);
                let left = start(i.srWindow.Left, i.dwCursorPosition.X, w, i.dwSize.X);
                let top = start(i.srWindow.Top, i.dwCursorPosition.Y, h, i.dwSize.Y);
                SetConsoleWindowInfo(was, 1, &SMALL_RECT { Left: left, Top: top, Right: left + w - 1, Bottom: top + h - 1 });
            }
            SetStdHandle(STD_OUTPUT_HANDLE, was);
            SetConsoleActiveScreenBuffer(was);
            CloseHandle(own);
        }
        true
    }

    fn info(buffer: HANDLE) -> Option<CONSOLE_SCREEN_BUFFER_INFO> {
        unsafe {
            let mut i = std::mem::zeroed();
            (GetConsoleScreenBufferInfo(buffer, &mut i) != 0).then_some(i)
        }
    }

    /// The size of the window, after making our buffer fit it. `None`: not our buffer. Not to be
    /// called while a frame is being written: that moves the cursor too.
    pub fn size() -> Option<(u16, u16)> {
        let own = OWN.load(Ordering::SeqCst);
        if own.is_null() {
            return None;
        }
        let i = info(own)?;
        unsafe {
            let (w, h) = (i.srWindow.Right - i.srWindow.Left + 1, i.srWindow.Bottom - i.srWindow.Top + 1);
            if (i.dwSize.X, i.dwSize.Y) != (w, h) {
                SetConsoleCursorPosition(own, COORD { X: 0, Y: 0 });
                SetConsoleWindowInfo(own, 1, &SMALL_RECT { Left: 0, Top: 0, Right: w - 1, Bottom: h - 1 });
                SetConsoleScreenBufferSize(own, COORD { X: w, Y: h });
            }
            Some((w as u16, h as u16))
        }
    }

    pub fn write(frame: &[u8]) -> Option<Result<()>> {
        let own = OWN.load(Ordering::SeqCst);
        if own.is_null() {
            return None;
        }
        let text: Vec<u16> = String::from_utf8_lossy(frame).encode_utf16().collect();
        let mut n = 0;
        let ok = unsafe { WriteConsoleW(own, text.as_ptr(), text.len() as u32, &mut n, null()) } != 0;
        Some(if ok { Ok(()) } else { Err(Error::last_os_error()) })
    }
}
