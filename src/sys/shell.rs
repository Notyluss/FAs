//! Integration with the Windows shell: tray icon and menu, and "Start with Windows".

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::win;
use crate::data::shortcuts::{self, Action};

pub const MENU_CAPTURE: usize = 1;
pub const MENU_HISTORY: usize = 2;
pub const MENU_SHORTCUTS: usize = 3;
pub const MENU_AUTOSTART: usize = 4;
pub const MENU_QUIT: usize = 5;

/// Started at sign-in: go straight to the tray, without opening the window.
pub const BACKGROUND_FLAG: &str = "--background";
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Zooompile");

/// The application icon embedded in the executable (resource 1), at the given pixel size.
pub fn icon(size: i32) -> HICON {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        LoadImageW(instance, PCWSTR(std::ptr::without_provenance(1)), IMAGE_ICON, size, size, LR_SHARED)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

pub fn add_icon(hwnd: HWND, message: u32) {
    let mut d = icon_data(hwnd);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = message;
    d.hIcon = icon(unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) });
    for (to, from) in d.szTip.iter_mut().zip("Zooompile".encode_utf16()) {
        *to = from;
    }
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &d) }.as_bool() {
        win::log("could not add the tray icon");
    }
}

pub fn remove_icon(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
    }
}

/// Shows the tray menu and returns the chosen command (0 if dismissed).
pub fn menu(hwnd: HWND) -> usize {
    let bindings = shortcuts::current();
    // Text after a tab is right-aligned as the shortcut.
    let with_keys = |name: &str, action| bindings.label(action).map_or(name.into(), |k| format!("{name}\t{k}"));
    win::popup_menu(
        hwnd,
        &[
            (MENU_CAPTURE, with_keys("Capture Area", Action::Capture), false),
            (MENU_HISTORY, with_keys("Show History", Action::Window), false),
            (MENU_SHORTCUTS, "Shortcuts\u{2026}".into(), false),
            (0, String::new(), false),
            (MENU_AUTOSTART, "Start with Windows".into(), autostart()),
            (MENU_QUIT, "Quit Zooompile".into(), false),
        ],
    )
}

pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

/// A per-user `Run` registry value, only changed when the user asks for it.
pub fn set_autostart(on: bool) {
    let result = if on {
        let Ok(exe) = std::env::current_exe() else { return };
        let command = format!("\"{}\" {BACKGROUND_FLAG}", exe.display());
        let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
        let (data, bytes) = (Some(wide.as_ptr() as _), (wide.len() * 2) as u32);
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, REG_SZ.0, data, bytes) }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) }
    };
    if result.is_err() {
        win::log("could not change the start-with-Windows setting");
    }
}

/// If the program was moved since the setting was turned on, point it at the new location.
pub fn refresh_autostart() {
    if autostart() {
        set_autostart(true);
    }
}
