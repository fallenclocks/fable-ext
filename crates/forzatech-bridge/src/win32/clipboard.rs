//! Win32 clipboard for the overlay. imgui-sys is built with `IMGUI_DISABLE_WIN32_FUNCTIONS`,
//! so Dear ImGui has no clipboard of its own: copy buttons and Ctrl+C/V in text fields go
//! through this backend.

#![allow(unsafe_code)]

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

/// `CF_UNICODETEXT`.
const CF_UNICODETEXT: u32 = 13;
/// Longest text read from or written to the clipboard (in UTF-16 units).
const MAX_UNITS: usize = 1 << 20;

/// [`imgui::ClipboardBackend`] over the Windows clipboard.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Win32Clipboard;

impl imgui::ClipboardBackend for Win32Clipboard {
    fn get(&mut self) -> Option<String> {
        // SAFETY: Standard open/read/close sequence; the handle is only used while open and
        // the locked buffer is read up to its NUL terminator (bounded by MAX_UNITS).
        unsafe {
            IsClipboardFormatAvailable(CF_UNICODETEXT).ok()?;
            OpenClipboard(None).ok()?;
            let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
                let mem = HGLOBAL(h.0);
                let ptr = GlobalLock(mem).cast::<u16>();
                if ptr.is_null() {
                    return None;
                }
                let mut len = 0usize;
                while len < MAX_UNITS && *ptr.add(len) != 0 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(core::slice::from_raw_parts(ptr, len));
                let _ = GlobalUnlock(mem);
                Some(s)
            });
            let _ = CloseClipboard();
            text
        }
    }

    fn set(&mut self, value: &str) {
        let wide: Vec<u16> = value
            .encode_utf16()
            .take(MAX_UNITS)
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: The global block is sized for `wide`, filled while locked, and handed to
        // the clipboard (which then owns it); it is freed only if the hand-off fails.
        unsafe {
            if OpenClipboard(None).is_err() {
                return;
            }
            let _ = EmptyClipboard();
            if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
                let ptr = GlobalLock(mem).cast::<u16>();
                if ptr.is_null() {
                    let _ = GlobalFree(Some(mem));
                } else {
                    core::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                    let _ = GlobalUnlock(mem);
                    if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_err() {
                        let _ = GlobalFree(Some(mem));
                    }
                }
            }
            let _ = CloseClipboard();
        }
    }
}
