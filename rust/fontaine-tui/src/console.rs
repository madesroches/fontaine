//! Windows console input-mode ownership for terminal key decoding.

const INPUT_MODE_BITS: u32 = 0x0001 | 0x0002 | 0x0004 | 0x0200;

/// The console input mode the TUI reads in: raw, and without VT input, so a key press reaches the
/// reader as a record carrying its virtual key code.
pub fn claimed(mode: u32) -> u32 {
    mode & !INPUT_MODE_BITS
}

/// Puts the console input buffer in the mode required by crossterm's Windows record reader.
/// A process without a console has no input mode to claim, which is not an error for the session.
#[cfg(all(windows, not(test)))]
pub fn claim_input() {
    use std::ptr;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{GetConsoleMode, SetConsoleMode};

    let console_input: Vec<u16> = "CONIN$\0".encode_utf16().collect();
    // SAFETY: the terminated UTF-16 device path is valid and all optional pointers are null.
    let handle = unsafe {
        CreateFileW(
            console_input.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return;
    }
    let mut mode = 0;
    // SAFETY: CreateFileW returned a live console input handle and mode is writable.
    if unsafe { GetConsoleMode(handle, &mut mode) } != 0 {
        let target = claimed(mode);
        if target != mode {
            // SAFETY: handle is a live console input handle and target is a mode mask.
            let _ = unsafe { SetConsoleMode(handle, target) };
        }
    }
    // SAFETY: this function owns the handle returned by CreateFileW.
    let _ = unsafe { CloseHandle(handle) };
}

#[cfg(any(not(windows), test))]
pub fn claim_input() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claimed_clears_only_the_modes_owned_by_the_tui() {
        let owned = 0x0001 | 0x0002 | 0x0004 | 0x0200;
        let preserved = 0x0008 | 0x0010 | 0x0040 | 0x0080;
        assert_eq!(claimed(owned | preserved), preserved);
        assert_eq!(claimed(0xffff) & preserved, preserved);
        assert_eq!(claimed(0xffff) & owned, 0);
    }

    #[test]
    fn claiming_a_non_console_stdin_is_harmless() {
        claim_input();
    }
}
