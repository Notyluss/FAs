//! Win32 clipboard: read/write text, and snapshot/restore everything around a paste.

use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;

const CF_UNICODETEXT: u32 = 13;

pub struct Snapshot(Vec<(u32, Vec<u8>)>);

/// Changes every time any app writes to the clipboard.
pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Runs `f` with the clipboard open. Another app may hold it briefly, so retry.
fn with_open<T>(owner: HWND, f: impl FnOnce() -> T) -> Option<T> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(owner) }.is_ok() {
            let out = f();
            let _ = unsafe { CloseClipboard() };
            return Some(out);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    None
}

unsafe fn get(format: u32) -> Option<Vec<u8>> {
    let global = HGLOBAL(GetClipboardData(format).ok()?.0);
    let size = GlobalSize(global);
    let ptr = if size == 0 { std::ptr::null() } else { GlobalLock(global) as *const u8 };
    if ptr.is_null() {
        return None;
    }
    let data = std::slice::from_raw_parts(ptr, size).to_vec();
    let _ = GlobalUnlock(global);
    Some(data)
}

unsafe fn put(format: u32, data: &[u8]) -> bool {
    let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)) else { return false };
    let ptr = GlobalLock(global) as *mut u8;
    if !ptr.is_null() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        let _ = GlobalUnlock(global);
        // On success the system owns the memory.
        if SetClipboardData(format, HANDLE(global.0)).is_ok() {
            return true;
        }
    }
    let _ = GlobalFree(global);
    false
}

/// Password managers mark secrets with these formats; such content is never recorded.
unsafe fn is_private() -> bool {
    let excluded = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
    let history = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
    IsClipboardFormatAvailable(excluded).is_ok() || get(history).is_some_and(|b| b.first() == Some(&0))
}

/// `Err(())` means the clipboard was busy and the caller should try again later.
pub fn read_text(owner: HWND) -> Result<Option<String>, ()> {
    with_open(owner, || unsafe {
        let data = (!is_private()).then(|| get(CF_UNICODETEXT)).flatten()?;
        let wide: Vec<u16> =
            data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&c| c != 0).collect();
        Some(String::from_utf16_lossy(&wide))
    })
    .ok_or(())
}

pub fn write_text(owner: HWND, text: &str) -> bool {
    // Windows apps expect CRLF line endings.
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let data: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    with_open(owner, || unsafe { EmptyClipboard().is_ok() && put(CF_UNICODETEXT, &data) }).unwrap_or(false)
}

pub fn snapshot(owner: HWND) -> Option<Snapshot> {
    with_open(owner, || unsafe {
        let formats = std::iter::successors(Some(EnumClipboardFormats(0)), |&f| Some(EnumClipboardFormats(f)));
        let items = formats
            .take_while(|&f| f != 0)
            // GDI handles (bitmaps, metafiles, palettes, private objects) aren't memory blocks;
            // Windows re-creates bitmaps from CF_DIB.
            .filter(|&f| !matches!(f, 2 | 3 | 9 | 14 | 0x80..=0x8E | 0x300..=0x3FF))
            .filter_map(|f| get(f).map(|data| (f, data)))
            .collect();
        Snapshot(items)
    })
}

pub fn restore(owner: HWND, snapshot: &Snapshot) {
    with_open(owner, || unsafe {
        if EmptyClipboard().is_ok() {
            for (format, data) in &snapshot.0 {
                put(*format, data);
            }
        }
    });
}
