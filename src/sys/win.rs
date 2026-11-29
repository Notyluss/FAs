//! Thin wrappers over the Win32 calls used everywhere, plus the data folder and log.

use std::io::Write;
use std::path::PathBuf;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn create_window(class: PCWSTR, proc: WNDPROC, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE) -> HWND {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: instance.into(),
            hIcon: super::shell::icon(32),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        // Fails harmlessly if the class is already registered.
        RegisterClassW(&wc);
        CreateWindowExW(ex, class, w!("Zooompile"), style, 0, 0, 0, 0, None, None, instance, None)
            .expect("create window")
    }
}

/// Shows an overlay above everything without taking focus.
pub fn show_topmost(hwnd: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
    }
}

pub fn show(hwnd: HWND, command: SHOW_WINDOW_CMD) {
    unsafe {
        let _ = ShowWindow(hwnd, command);
    }
}

pub fn set_timer(hwnd: HWND, id: usize, milliseconds: u32) {
    unsafe {
        SetTimer(hwnd, id, milliseconds, None);
    }
}

pub fn kill_timer(hwnd: HWND, id: usize) {
    unsafe {
        let _ = KillTimer(hwnd, id);
    }
}

/// Waits for the compositor, so windows hidden a moment ago are really gone.
pub fn flush_compositor() {
    unsafe {
        let _ = DwmFlush();
    }
}

pub fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

/// DPI scale (1.0 = 96 dpi) and usable area of the monitor containing `p`.
pub fn monitor(p: POINT) -> (f32, RECT) {
    let (mut x, mut y) = (96u32, 96u32);
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        let _ = GetMonitorInfoW(monitor, &mut info);
    }
    (x as f32 / 96.0, info.rcWork)
}

/// The position packed into a mouse message (signed: monitors can lie left of or above zero).
pub fn point(lp: LPARAM) -> POINT {
    POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 }
}

/// A context menu at the pointer. Items are (id, text, checked); id 0 is a separator.
/// Returns the chosen id, or 0 if dismissed.
pub fn popup_menu(hwnd: HWND, items: &[(usize, String, bool)]) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        for (id, text, checked) in items {
            let kind = if *id == 0 { MF_SEPARATOR } else { MF_STRING };
            let check = if *checked { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, kind | check, *id, &HSTRING::from(text.as_str()));
        }
        let at = cursor();
        // Required so the menu closes when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, None);
        let _ = DestroyMenu(menu);
        choice.0 as usize
    }
}

/// A file in `%APPDATA%\Zooompile`, or in `ZOOOMPILE_DATA_DIR` if set (used for testing).
pub fn data_file(name: &str) -> Option<PathBuf> {
    let dir = match std::env::var_os("ZOOOMPILE_DATA_DIR") {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os("APPDATA")?).join("Zooompile"),
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(name))
}

/// Small diagnostic log (never contains clip text).
pub fn log(message: &str) {
    let Some(path) = data_file("debug.log") else { return };
    // Start over rather than grow without bound.
    let append = std::fs::metadata(&path).map_or(true, |m| m.len() < 512 * 1024);
    let file = std::fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(path);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{} {message}", crate::data::store::now());
    }
}
