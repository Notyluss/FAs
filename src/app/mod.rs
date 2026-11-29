//! The hidden controller window: startup, message dispatch, hotkeys and window toggling.
//!
//! Everything runs on one thread. Win32 calls can re-enter window procedures, so no
//! `RefCell` borrow is ever held across a call that sends messages.

mod clips;

pub use clips::*;

use std::cell::{Cell, RefCell};
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::AddClipboardFormatListener;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::data::shortcuts::{self, Action, Bindings, Shortcut, TapKeys};
use crate::data::store::Store;
use crate::sys::{input, shell, win};
use crate::ui::{history, hud, overlay, ring};

pub const CLASS: PCWSTR = w!("ZooompileController");
/// Sent by a second instance to bring up the window of the first.
pub const WM_APP_SHOW: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_OCR: u32 = WM_APP + 3;

const T_RETRY: usize = 1; // the clipboard was busy when a copy happened
const T_TAP: usize = 2; // watches for clicks while a modifier tap is possible
const T_PASTE: usize = 3; // waits for the ring to close and the keys to be released
const T_RESTORE: usize = 4; // puts the old clipboard back

thread_local! {
    static STORE: RefCell<Store> = RefCell::default();
    static CONTROLLER: Cell<HWND> = Cell::default();
    static PREVIOUS: Cell<HWND> = Cell::default();
    static TAP: RefCell<input::Tap> = RefCell::default();
    static TASKBAR_CREATED: Cell<u32> = Cell::default();
}

pub fn store<T>(f: impl FnOnce(&mut Store) -> T) -> T {
    STORE.with_borrow_mut(f)
}

/// Changes the clips and updates the window.
pub fn edit_store(f: impl FnOnce(&mut Store)) {
    store(f);
    history::sync(false);
}

pub fn set_status(status: impl Into<String>) {
    let status = status.into();
    store(|s| s.status = status);
    history::refresh();
}

fn hwnd() -> HWND {
    CONTROLLER.get()
}

// ---- Window toggling ------------------------------------------------------------------

fn show_history() {
    let front = unsafe { GetForegroundWindow() };
    if Some(front) != history::handle() {
        PREVIOUS.set(front);
    }
    history::show();
}

/// Show the window, or hide it and hand focus back to the app you were in.
fn toggle_history() {
    if !(history::visible() && Some(unsafe { GetForegroundWindow() }) == history::handle()) {
        return show_history();
    }
    history::hide();
    if unsafe { IsWindow(PREVIOUS.get()) }.as_bool() {
        input::force_foreground(PREVIOUS.get());
    }
}

// ---- Shortcuts ------------------------------------------------------------------------

/// Registers the current shortcuts; returns the ones another program already owns.
pub fn apply_shortcuts() -> Vec<Action> {
    input::register_hotkeys(hwnd(), &shortcuts::current())
}

/// While a new shortcut is being recorded, existing ones must reach the window as plain keys.
pub fn pause_hotkeys() {
    input::unregister_hotkeys(hwnd());
}

/// Changes one shortcut (`None` removes it). On failure nothing changes and the reason is returned.
pub fn set_shortcut(action: Action, shortcut: Option<Shortcut>) -> Result<(), String> {
    let mut bindings = shortcuts::current();
    if let Some(s) = shortcut {
        if let Some(problem) = s.problem() {
            return Err(problem.into());
        }
        if let Some(other) = bindings.conflict(action, s) {
            return Err(format!("{} is already used by \u{201c}{}\u{201d}", s.label(), other.name()));
        }
    }
    *bindings.slot(action) = shortcut;
    if input::register_hotkeys(hwnd(), &bindings).contains(&action) {
        apply_shortcuts();
        let label = shortcut.map_or_else(String::new, |s| s.label());
        return Err(format!("{label} is taken by Windows or another app"));
    }
    shortcuts::save(bindings);
    Ok(())
}

pub fn set_tap(keys: TapKeys) {
    let mut bindings = shortcuts::current();
    bindings.tap = keys;
    shortcuts::save(bindings);
    TAP.set(input::Tap::new(keys));
}

pub fn reset_shortcuts() {
    shortcuts::save(Bindings::default());
    set_tap(Bindings::default().tap);
    set_status(match labels(&apply_shortcuts()) {
        Some(list) => format!("Restored defaults; another app uses {list}"),
        None => "Restored the default shortcuts".into(),
    });
}

fn labels(actions: &[Action]) -> Option<String> {
    let labels: Vec<_> = actions.iter().filter_map(|&a| shortcuts::current().label(a)).collect();
    (!labels.is_empty()).then(|| labels.join(", "))
}

// ---- Input ----------------------------------------------------------------------------

fn keyboard(lp: LPARAM) {
    let Some((vk, extended, pressed)) = input::key_event(lp) else { return };
    let (fired, armed) = TAP.with_borrow_mut(|t| {
        // Keys pressed while recording a shortcut must not toggle the window.
        if input::mouse_buttons_down() || history::recording() {
            t.cancel();
        }
        (t.key(vk, extended, pressed, Instant::now()), t.armed())
    });
    if armed {
        win::set_timer(hwnd(), T_TAP, 25);
    } else {
        win::kill_timer(hwnd(), T_TAP);
    }
    if fired && !overlay::active() {
        toggle_history();
    }
}

fn watch_clicks() {
    if input::mouse_buttons_down() {
        TAP.with_borrow_mut(input::Tap::cancel);
        win::kill_timer(hwnd(), T_TAP);
    }
}

fn hotkey(id: i32) {
    TAP.with_borrow_mut(input::Tap::cancel);
    match input::action_of(id) {
        Some(Action::Capture) => capture(),
        Some(Action::Older) => cycle(1, true),
        Some(Action::Newer) => cycle(-1, true),
        Some(Action::Wheel) if !overlay::active() => ring::press(),
        Some(Action::Window) => toggle_history(),
        _ => {}
    }
}

fn tray_menu(hwnd: HWND) {
    match shell::menu(hwnd) {
        shell::MENU_CAPTURE => capture(),
        shell::MENU_HISTORY => show_history(),
        shell::MENU_SHORTCUTS => {
            show_history();
            history::open_settings();
        }
        shell::MENU_AUTOSTART => shell::set_autostart(!shell::autostart()),
        shell::MENU_QUIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => hotkey(wp.0 as i32),
        WM_TIMER => match wp.0 {
            T_RETRY => clipboard_changed(),
            T_TAP => watch_clicks(),
            T_PASTE => paste_when_ready(),
            T_RESTORE => restore_clipboard(),
            _ => {}
        },
        WM_CLIPBOARDUPDATE => clipboard_changed(),
        WM_INPUT => {
            keyboard(lp);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_APP_SHOW => show_history(),
        WM_APP_OCR => ocr_finished(*Box::from_raw(lp.0 as *mut Result<String, String>)),
        WM_APP_TRAY => match lp.0 as u32 {
            WM_LBUTTONUP => show_history(),
            WM_RBUTTONUP => tray_menu(hwnd),
            _ => {}
        },
        WM_DESTROY => {
            restore_clipboard();
            shell::remove_icon(hwnd);
            PostQuitMessage(0);
        }
        // Explorer restarted, so the tray icon has to be added again.
        m if m != 0 && m == TASKBAR_CREATED.get() => shell::add_icon(hwnd, WM_APP_TRAY),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

pub fn run() {
    store(|s| *s = Store::load(win::data_file("history.json")));
    mark_clipboard_seen();

    // A hidden top-level window (not message-only), so it receives the taskbar broadcast.
    let hwnd = win::create_window(CLASS, Some(wndproc), WS_EX_TOOLWINDOW, WS_POPUP);
    CONTROLLER.set(hwnd);
    TASKBAR_CREATED.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    shell::add_icon(hwnd, WM_APP_TRAY);
    shortcuts::load();
    TAP.set(input::Tap::new(shortcuts::current().tap));
    let taken = labels(&apply_shortcuts());
    win::log(&format!("launch, unavailable hotkeys: [{}]", taken.as_deref().unwrap_or("")));
    if unsafe { AddClipboardFormatListener(hwnd) }.is_err() {
        win::log("could not watch the clipboard");
    }
    if !input::watch_keyboard(hwnd) {
        win::log("could not watch the keyboard; the tap gesture is off");
    }
    shell::refresh_autostart();

    if !std::env::args().any(|a| a == shell::BACKGROUND_FLAG) {
        show_history();
    }
    if let Some(list) = taken {
        set_status(format!("Used by another app: {list}"));
        let body = format!("Another app already uses {list}. Change them under Shortcuts.");
        hud::show("Some shortcuts are unavailable", &body);
    }

    let mut message = MSG::default();
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
