//! What happens to clips: recording copies, selecting, capturing text and pasting.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{hwnd, set_status, store, T_PASTE, T_RESTORE, T_RETRY, WM_APP_OCR};
use crate::data::store::Source;
use crate::sys::{clipboard, input, ocr, win};
use crate::ui::{history, hud, overlay, ring};

struct Restore {
    snapshot: clipboard::Snapshot,
    /// Clipboard sequence right after our write; if it moved, someone else copied since.
    sequence: u32,
}

thread_local! {
    static LAST_SEQUENCE: Cell<u32> = Cell::default();
    /// The clip waiting to be pasted, and when it was picked.
    static PASTE: Cell<Option<(u64, Instant)>> = Cell::default();
    static RESTORE: RefCell<Option<Restore>> = RefCell::default();
}

pub fn mark_clipboard_seen() {
    LAST_SEQUENCE.set(clipboard::sequence());
}

/// Puts text on the system clipboard without re-adding it to history.
fn write_clipboard(text: &str) -> bool {
    let ok = clipboard::write_text(hwnd(), text);
    mark_clipboard_seen();
    ok
}

/// Records a normal copy made in any app.
pub fn clipboard_changed() {
    win::kill_timer(hwnd(), T_RETRY);
    if clipboard::sequence() == LAST_SEQUENCE.get() {
        return;
    }
    // If the clipboard is busy, leave the sequence unmarked and try again shortly.
    let Ok(text) = clipboard::read_text(hwnd()) else { return win::set_timer(hwnd(), T_RETRY, 250) };
    mark_clipboard_seen();
    if text.is_some_and(|t| store(|s| s.add(&t, Source::Copy)).is_some()) {
        history::sync(false);
    }
}

pub fn select(index: usize, show_hud: bool) {
    let Some((text, count)) = store(|s| s.clips.get(index).map(|c| (c.text.clone(), s.clips.len()))) else { return };
    // An explicit choice replaces whatever a pending paste was going to restore.
    RESTORE.take();
    let ok = write_clipboard(&text);
    store(|s| {
        s.index = index;
        s.status = if ok { format!("Clipboard \u{2190} item {}", index + 1) } else { "Clipboard is busy".into() };
    });
    history::sync(true);
    if show_hud {
        hud::show(&format!("{} / {count}", index + 1), &text);
    }
}

/// +1 = older, -1 = newer (wraps around).
pub fn cycle(delta: isize, show_hud: bool) {
    match store(|s| s.cycled(delta)) {
        Some(i) => select(i, show_hud),
        None if show_hud => hud::show("History is empty", ""),
        None => {}
    }
}

pub fn capture() {
    if overlay::active() {
        return;
    }
    // Remove our own overlays at once so they aren't in the screenshot.
    ring::teardown();
    hud::hide();
    set_status("Drag to select an area (Esc to cancel)\u{2026}");
    overlay::start();
}

/// The selection overlay closed; recognize the text on a worker thread.
pub fn capture_finished(image: Option<ocr::Image>, otherwise: &str) {
    let Some(image) = image else { return set_status(otherwise) };
    set_status("Reading text\u{2026}");
    let target = hwnd().0 as isize;
    std::thread::spawn(move || unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
        let result: Box<Result<String, String>> = Box::new(ocr::text(&image).map_err(|e| e.to_string()));
        let raw = Box::into_raw(result);
        if PostMessageW(HWND(target as _), WM_APP_OCR, WPARAM(0), LPARAM(raw as isize)).is_err() {
            drop(Box::from_raw(raw));
        }
    });
}

pub fn ocr_finished(result: Result<String, String>) {
    let text = match result {
        Ok(text) => text,
        Err(e) => {
            win::log(&format!("OCR failed: {e}"));
            set_status("OCR failed");
            let help = "Check that Windows has an OCR language pack installed (Settings > Time & language > Language).";
            return hud::show("OCR failed", help);
        }
    };
    let Some(text) = store(|s| s.add(&text, Source::Ocr)) else {
        set_status("No text found in selection");
        return hud::show("No text found", "");
    };
    RESTORE.take();
    if write_clipboard(&text) {
        set_status(format!("Copied {} characters", text.chars().count()));
        hud::show("Copied", &text);
    } else {
        set_status("Saved, but the clipboard is busy");
        hud::show("Saved to history", "The clipboard was busy; select the item to copy it.");
    }
    history::sync(true);
}

/// Paste a clip into the focused app, then restore whatever was on the clipboard before.
pub fn paste_later(id: u64) {
    PASTE.set(Some((id, Instant::now())));
    win::set_timer(hwnd(), T_PASTE, 20);
}

pub fn paste_when_ready() {
    let Some((id, since)) = PASTE.get() else { return };
    // Give the ring a moment to close, then wait (at most 1 s more) for the keys to be released.
    let waited = since.elapsed().as_millis();
    if waited < 50 || (input::modifiers_held() && waited < 1050) {
        return;
    }
    win::kill_timer(hwnd(), T_PASTE);
    PASTE.set(None);
    let found = store(|s| s.clips.iter().position(|c| c.id == id).map(|i| (i, s.clips[i].text.clone())));
    let Some((index, text)) = found else { return };

    // Keep the original snapshot if an earlier paste hasn't been restored yet.
    let earlier = RESTORE.take().filter(|r| r.sequence == clipboard::sequence());
    let snapshot = earlier.map(|r| r.snapshot).or_else(|| clipboard::snapshot(hwnd()));
    if !write_clipboard(&text) {
        return hud::show("Not pasted", "The clipboard is busy. Try again.");
    }
    let sequence = clipboard::sequence();
    let sent = input::send_paste();
    win::log(&format!("paste item {}, sent={sent}", index + 1));
    store(|s| {
        s.index = index;
        s.status = format!("{} item {}", if sent { "Pasted" } else { "Copied" }, index + 1);
    });
    history::refresh();
    if !sent {
        return hud::show("Copied (not pasted)", "Windows blocked the keystroke. Press Ctrl+V yourself.");
    }
    if let Some(snapshot) = snapshot {
        RESTORE.set(Some(Restore { snapshot, sequence }));
        // Give the target app time to read the clipboard before restoring it.
        win::set_timer(hwnd(), T_RESTORE, 500);
    }
}

pub fn restore_clipboard() {
    win::kill_timer(hwnd(), T_RESTORE);
    if let Some(r) = RESTORE.take().filter(|r| r.sequence == clipboard::sequence()) {
        clipboard::restore(hwnd(), &r.snapshot);
        mark_clipboard_seen();
    }
}
