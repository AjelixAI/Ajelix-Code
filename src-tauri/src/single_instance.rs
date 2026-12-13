//! Prevent duplicate desktop instances and their competing token refreshes.

#[cfg(windows)]
mod imp {
    use std::sync::LazyLock;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    const NAME: &str = "Local\\AjelixDesktop.SingleInstance";

    struct Guard {
        _handle: isize,
        first: bool,
    }

    static GUARD: LazyLock<Guard> = LazyLock::new(|| {
        // When `AJELIX_DATA_DIR` is explicitly set (e.g. isolated E2E test or
        // side-by-side dev profile), scope the mutex to that profile so it does
        // not collide with the user's primary AjelixCode instance.
        let mutex_name = match std::env::var("AJELIX_DATA_DIR") {
            Ok(dir) if !dir.trim().is_empty() => {
                use sha2::{Digest, Sha256};
                let hash = format!("{:x}", Sha256::digest(dir.trim().as_bytes()));
                format!("{NAME}.{}", &hash[..12])
            }
            _ => NAME.to_owned(),
        };
        let name: Vec<u16> = mutex_name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the name is a valid NUL-terminated UTF-16 buffer.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Guard {
                _handle: 0,
                first: true,
            };
        }
        // SAFETY: reading the thread-local last-error is always valid.
        let duplicate = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        Guard {
            _handle: handle as isize,
            first: !duplicate,
        }
    });

    pub fn acquire() -> bool {
        GUARD.first
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn acquire() -> bool {
        true
    }
}

pub use imp::acquire;

#[cfg(windows)]
pub fn activate_existing() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    for title in ["AjelixCode", "Ajelix"] {
        let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: class is null and the title is a valid NUL-terminated UTF-16 buffer.
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if hwnd.is_null() {
            continue;
        }
        // SAFETY: hwnd came from FindWindowW and is used only for window messages.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
        return;
    }
}

#[cfg(not(windows))]
pub fn activate_existing() {}
