// Zooompile: select a screen area, OCR it, copy the text, keep a cyclable clipboard history.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod data;
mod sys;
mod ui;

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_SINGLETHREADED};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, PostMessageW, ASFW_ANY};

fn main() {
    // DPI awareness comes from the embedded manifest.
    unsafe {
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);
        // Only one copy may own the hotkeys; a second launch just opens the first one's window.
        let _mutex = CreateMutexW(None, true, w!("Local\\ZooompileSingleInstance"));
        if GetLastError() != ERROR_ALREADY_EXISTS {
            app::run();
        } else if let Ok(first) = FindWindowW(app::CLASS, None) {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = PostMessageW(first, app::WM_APP_SHOW, WPARAM(0), LPARAM(0));
        }
    }
}
