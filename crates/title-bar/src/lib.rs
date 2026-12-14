//! The native Windows title bar's light/dark mode (BUG-058).
//!
//! Windows draws the title bar of a window with server-side decorations light unless the window asks for the dark one
//! with `DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE)`. GPUI sets it from the Windows app mode when the window
//! opens and whenever that mode changes; MyXterm's own theme (Dark, Light, High contrast, or "follow system") decides
//! instead, so the app calls [`set_dark`] after GPUI, every time its effective theme changes.
//!
//! macOS and Linux: nothing to do ([`set_dark`] returns `false`). macOS draws its title bar from the window's
//! appearance; on Linux the window manager draws it.
//!
//! This crate exists so that the `unsafe` this OS call needs lives in one small reviewed file and the rest of the app
//! stays `#![forbid(unsafe_code)]` (the same arrangement as `jettyterm-kbd-probe`). It changes nothing but this one
//! attribute of the window it is given.

#![deny(unsafe_code)]

/// Asks Windows to draw the title bar of window `hwnd` (a Win32 `HWND`) dark (`true`) or light (`false`). Returns
/// whether Windows accepted it. Windows 10 before 20H1 has no such attribute and answers with an error: the bar keeps
/// its look. An invalid handle is an error too, never undefined behaviour. No-op (`false`) off Windows.
pub fn set_dark(hwnd: isize, dark: bool) -> bool {
    imp::set_dark(hwnd, dark)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::c_void;

    /// `DWMWA_USE_IMMERSIVE_DARK_MODE` (dwmapi.h), Windows 10 20H1 and later.
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    pub fn set_dark(hwnd: isize, dark: bool) -> bool {
        if hwnd == 0 {
            return false;
        }
        // A Win32 BOOL.
        let value: i32 = i32::from(dark);
        // SAFETY: `value` is a live, aligned 4-byte BOOL for the duration of the call and `size` says exactly that;
        // DWM only reads it. A stale or foreign HWND makes the call fail with an HRESULT, it is not dereferenced by us.
        let hr = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const value).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            )
        };
        hr >= 0
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn set_dark(_hwnd: isize, _dark: bool) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_window_is_refused() {
        assert!(!set_dark(0, true));
        assert!(!set_dark(0, false));
    }
}
