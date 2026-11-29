//! The history window's behaviour: window messages, scrolling, and the shortcut editor.

mod view;

pub use view::{draw, Look};

use std::cell::RefCell;
use std::time::Instant;

use view::{list_area, max_scroll, thumb, Cmd, ROW, TOOLBAR};
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::fx::Spring;
use super::gfx::{Bitmap, Rect};
use crate::app::{self, edit_store, set_status, store};
use crate::data::shortcuts::{self, Action, Shortcut};
use crate::data::store::Store;
use crate::sys::{input, win};

const MIN_W: f32 = 680.0;
const MIN_H: f32 = 490.0;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const T_CLOCK: usize = 1; // keeps "x min ago" current while visible
const T_ANIMATE: usize = 2;

#[derive(Default)]
struct State {
    hwnd: Option<HWND>,
    /// The lasting parts of the appearance; sizes and positions are filled in when painting.
    look: Look,
    scroll: Spring,
    scroll_target: f32,
    selection: Spring,
    /// Pointer offset inside the scrollbar thumb while dragging it.
    drag: Option<f32>,
    animating: Option<Instant>,
    /// Reused between paints; recreated when the window size changes.
    canvas: Option<Bitmap>,
    /// Clickable areas from the last paint.
    hits: Vec<(Rect, Cmd)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(f)
}

pub fn handle() -> Option<HWND> {
    state(|s| s.hwnd)
}

/// Client size in logical units, and the DPI scale.
fn metrics(hwnd: HWND) -> (f32, f32, f32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        (r.right as f32 / scale, r.bottom as f32 / scale, scale)
    }
}

pub fn refresh() {
    if let Some(hwnd) = handle() {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// Catches up with the store. `reveal` scrolls to the selection and glides the highlight
/// there; otherwise (the list changed) the highlight jumps straight to its place.
pub fn sync(reveal: bool) {
    let Some(hwnd) = handle() else { return };
    let height = metrics(hwnd).1;
    let index = store(|s| s.index);
    state(|s| {
        if reveal {
            let top = index as f32 * ROW;
            let visible = list_area(0.0, height).h;
            if top < s.scroll_target || top + ROW > s.scroll_target + visible {
                s.scroll_target = top + ROW / 2.0 - visible / 2.0;
            }
        } else {
            s.selection = Spring::at(index as f32);
        }
    });
    glide(hwnd);
}

/// Clamps the scroll target and animates toward it.
fn glide(hwnd: HWND) {
    let height = metrics(hwnd).1;
    let count = store(|s| s.clips.len());
    state(|s| {
        s.scroll_target = s.scroll_target.clamp(0.0, max_scroll(count, height));
        if s.animating.is_none() {
            s.animating = Some(Instant::now());
            win::set_timer(hwnd, T_ANIMATE, 10);
        }
    });
    refresh();
}

/// One animation frame; the timer stops once the springs come to rest.
fn animate(hwnd: HWND) {
    let index = store(|s| s.index) as f32;
    state(|s| {
        let now = Instant::now();
        let dt = s.animating.replace(now).map_or(0.016, |t| (now - t).as_secs_f32().min(0.05));
        let a = s.scroll.step(s.scroll_target, 0.28, 1.0, dt, 0.3);
        let b = s.selection.step(index, 0.30, 0.80, dt, 0.003);
        if a && b {
            s.animating = None;
            win::kill_timer(hwnd, T_ANIMATE);
        }
    });
    refresh();
}

pub fn visible() -> bool {
    handle().is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() })
}

pub fn show() {
    let hwnd = handle().unwrap_or_else(create);
    win::show(hwnd, if unsafe { IsIconic(hwnd) }.as_bool() { SW_RESTORE } else { SW_SHOW });
    win::set_timer(hwnd, T_CLOCK, 15_000);
    input::force_foreground(hwnd);
    sync(false);
}

pub fn hide() {
    if state(|s| s.look.settings) {
        close_settings();
    }
    if let Some(hwnd) = handle() {
        win::kill_timer(hwnd, T_CLOCK);
        win::show(hwnd, SW_HIDE);
        // Give the memory back while we're only a tray icon.
        state(|s| s.canvas = None);
    }
}

fn dwm<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) -> bool {
    unsafe { DwmSetWindowAttribute(hwnd, attribute, value as *const T as _, size_of::<T>() as u32) }.is_ok()
}

fn create() -> HWND {
    // A caption style (for shadows and minimise animations) with no system menu, so
    // Windows draws no buttons of its own; the frame is removed in WM_NCCALCSIZE.
    let style = WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
    let hwnd = win::create_window(w!("ZooompileHistory"), Some(wndproc), WS_EX_APPWINDOW, style);
    // Windows 11: slightly rounded corners, dark mode and the Mica material.
    dwm(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL(1));
    dwm(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUNDSMALL);
    let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    let extended = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) }.is_ok();
    // Fails before Windows 11 22H2, where we paint an opaque background instead.
    let translucent = extended && dwm(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_MAINWINDOW);
    state(|s| (s.hwnd, s.look.translucent) = (Some(hwnd), translucent));

    let (scale, area) = win::monitor(win::cursor());
    let w = ((720.0 * scale) as i32).min(area.right - area.left);
    let h = ((640.0 * scale) as i32).min(area.bottom - area.top);
    let (x, y) = ((area.left + area.right - w) / 2, (area.top + area.bottom - h) / 2);
    unsafe {
        let _ = SetWindowTextW(hwnd, w!("Zooompile \u{2014} Clipboard History"));
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    hwnd
}

// ---- Shortcut editor ------------------------------------------------------------------

/// True while waiting for the user to press a new shortcut.
pub fn recording() -> bool {
    state(|s| s.look.recording.is_some())
}

pub fn open_settings() {
    state(|s| s.look.settings = true);
    set_status("Click a shortcut, then press the new keys");
}

fn close_settings() {
    stop_recording();
    state(|s| s.look.settings = false);
    set_status("Ready");
    sync(false);
}

/// Stops listening for keys, if we were, and returns the action that was being recorded.
fn stop_recording() -> Option<Action> {
    let was = state(|s| s.look.recording.take());
    if was.is_some() {
        app::apply_shortcuts();
        refresh();
    }
    was
}

fn cancel_recording() {
    if stop_recording().is_some() {
        set_status("Shortcut unchanged");
    }
}

fn removed(action: Action) -> String {
    format!("Removed the shortcut for \u{201c}{}\u{201d}", action.name())
}

/// A key went down while recording.
fn record(vk: u32) {
    let Some(action) = state(|s| s.look.recording) else { return };
    let mods = input::message_modifiers();
    if shortcuts::is_modifier_key(vk) {
        return refresh();
    }
    if mods == 0 && vk == VK_ESCAPE.0 as u32 {
        return cancel_recording();
    }
    let removing = mods == 0 && (vk == VK_BACK.0 as u32 || vk == VK_DELETE.0 as u32);
    let new = (!removing).then_some(Shortcut { mods, vk });
    match app::set_shortcut(action, new) {
        Ok(()) => {
            stop_recording();
            set_status(new.map_or_else(|| removed(action), |s| format!("{} is now {}", action.name(), s.label())));
        }
        Err(reason) => {
            // Keep listening so another combination can be tried straight away.
            app::pause_hotkeys();
            set_status(reason);
        }
    }
}

// ---- Mouse ----------------------------------------------------------------------------

/// The topmost clickable thing at a point.
fn hit(x: f32, y: f32) -> Option<Cmd> {
    state(|s| s.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|h| h.1))
}

fn run(hwnd: HWND, cmd: Cmd, was_recording: Option<Action>) {
    match cmd {
        Cmd::Close => hide(),
        Cmd::Minimize => win::show(hwnd, SW_MINIMIZE),
        Cmd::Zoom => win::show(hwnd, if unsafe { IsZoomed(hwnd) }.as_bool() { SW_RESTORE } else { SW_MAXIMIZE }),
        Cmd::Capture => app::capture(),
        Cmd::Older => app::cycle(1, false),
        Cmd::Newer => app::cycle(-1, false),
        Cmd::ClearWheel => edit_store(Store::clear_captures),
        Cmd::ClearAll => edit_store(Store::clear),
        Cmd::Settings => open_settings(),
        Cmd::Done => close_settings(),
        Cmd::Select(i) => app::select(i, false),
        Cmd::Delete(i) => edit_store(|s| s.delete(i)),
        // Clicking the field being recorded just cancels.
        Cmd::Record(action) if was_recording != Some(action) => {
            state(|s| s.look.recording = Some(action));
            app::pause_hotkeys();
            set_status(format!("Press the new keys for \u{201c}{}\u{201d}", action.name()));
        }
        Cmd::Record(_) => {}
        Cmd::Unbind(action) => {
            if app::set_shortcut(action, None).is_ok() {
                set_status(removed(action));
            }
        }
        Cmd::Tap => {
            let next = shortcuts::current().tap.next();
            app::set_tap(next);
            set_status(format!("Tap to open window: {}", next.label()));
        }
        Cmd::Reset => app::reset_shortcuts(),
    }
}

fn click(hwnd: HWND, x: f32, y: f32) {
    let was = stop_recording();
    if was.is_some() {
        set_status("Shortcut unchanged");
    }
    if drag_start(hwnd, x, y) {
        return;
    }
    if let Some(cmd) = hit(x, y) {
        run(hwnd, cmd, was);
    }
}

/// Grabs the scrollbar if the click landed on it.
fn drag_start(hwnd: HWND, x: f32, y: f32) -> bool {
    let (w, h, _) = metrics(hwnd);
    let count = store(|s| s.clips.len());
    let grabbed = state(|s| {
        let t = thumb(w, h, count, s.scroll.value)?;
        if s.look.settings || x < t.x - 4.0 || !list_area(w, h).contains(x, y) {
            return None;
        }
        // Clicking the track jumps the thumb under the pointer.
        s.drag = Some(if y >= t.y && y < t.y + t.h { y - t.y } else { t.h / 2.0 });
        Some(())
    });
    if grabbed.is_some() {
        unsafe {
            SetCapture(hwnd);
        }
        drag(hwnd, y);
    }
    grabbed.is_some()
}

fn drag(hwnd: HWND, y: f32) {
    let (w, h, _) = metrics(hwnd);
    let count = store(|s| s.clips.len());
    state(|s| {
        let (Some(grab), Some(t)) = (s.drag, thumb(w, h, count, s.scroll.value)) else { return };
        let area = list_area(w, h).inflate(-4.0);
        let travel = (area.h - t.h).max(1.0);
        s.scroll_target = ((y - grab - area.y) / travel).clamp(0.0, 1.0) * max_scroll(count, h);
        s.scroll = Spring::at(s.scroll_target);
    });
    refresh();
}

fn context_menu(hwnd: HWND, x: f32, y: f32) {
    let Some(Cmd::Select(i)) = hit(x, y) else { return };
    // Remember the clip itself: the list can change while the menu is open.
    let Some(id) = store(|s| s.clips.get(i).map(|c| c.id)) else { return };
    if win::popup_menu(hwnd, &[(1, "Delete".into(), false)]) == 1 {
        edit_store(|s| {
            if let Some(i) = s.clips.iter().position(|c| c.id == id) {
                s.delete(i);
            }
        });
    }
}

fn position(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let scale = metrics(hwnd).2;
    let p = win::point(lp);
    (p.x as f32 / scale, p.y as f32 / scale)
}

/// Resize borders and the draggable top area of the frameless window.
fn hit_test(hwnd: HWND, lp: LPARAM) -> u32 {
    let mut p: POINT = win::point(lp);
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
    }
    let (w, h, scale) = metrics(hwnd);
    let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
    if !unsafe { IsZoomed(hwnd) }.as_bool() {
        const EDGE: f32 = 7.0;
        let edge = match (x < EDGE, x >= w - EDGE, y < EDGE, y >= h - EDGE) {
            (true, _, true, _) => Some(HTTOPLEFT),
            (_, true, true, _) => Some(HTTOPRIGHT),
            (true, _, _, true) => Some(HTBOTTOMLEFT),
            (_, true, _, true) => Some(HTBOTTOMRIGHT),
            (true, ..) => Some(HTLEFT),
            (_, true, ..) => Some(HTRIGHT),
            (_, _, true, _) => Some(HTTOP),
            (.., true) => Some(HTBOTTOM),
            _ => None,
        };
        if let Some(e) = edge {
            return e;
        }
    }
    if y < TOOLBAR && hit(x, y).is_none() {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(hwnd, &mut ps) };
    let (width, height, scale) = metrics(hwnd);
    let (px_w, px_h) = ((width * scale).round() as i32, (height * scale).round() as i32);
    let count = store(|s| s.clips.len());
    let (look, canvas) = state(|s| {
        let max = max_scroll(count, height);
        s.scroll_target = s.scroll_target.clamp(0.0, max);
        if s.scroll.value > max && s.animating.is_none() {
            s.scroll = Spring::at(max);
        }
        let look = Look {
            width,
            height,
            scroll: s.scroll.value,
            selection: s.selection.value,
            maximized: unsafe { IsZoomed(hwnd) }.as_bool(),
            held: if s.look.recording.is_some() { input::message_modifiers() } else { 0 },
            bindings: shortcuts::current(),
            ..s.look
        };
        (look, s.canvas.take().filter(|c| c.width == px_w && c.height == px_h))
    });
    if let Some(bitmap) = canvas.or_else(|| Bitmap::new(px_w, px_h).ok()) {
        if let Ok(hits) = store(|store| bitmap.draw(scale, |p| draw(p, store, &look))) {
            // The alpha channel is preserved, so the system backdrop shows through.
            unsafe {
                let _ = BitBlt(dc, 0, 0, px_w, px_h, bitmap.dc, 0, 0, SRCCOPY);
            }
            state(|s| s.hits = hits);
        }
        state(|s| s.canvas = Some(bitmap));
    }
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

fn key_down(vk: VIRTUAL_KEY) {
    match vk {
        VK_ESCAPE if state(|s| s.look.settings) => close_settings(),
        _ if state(|s| s.look.settings) => {}
        VK_ESCAPE => hide(),
        VK_DOWN => app::cycle(1, false),
        VK_UP => app::cycle(-1, false),
        VK_DELETE => edit_store(|s| s.delete(s.index)),
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        // The whole window is client area. A maximized window overhangs the screen by the
        // frame thickness, so pull it back in.
        WM_NCCALCSIZE if wp.0 != 0 => {
            if IsZoomed(hwnd).as_bool() {
                let dpi = GetDpiForWindow(hwnd);
                let frame = GetSystemMetricsForDpi(SM_CXFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                let r = &mut (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                *r =
                    RECT { left: r.left + frame, top: r.top + frame, right: r.right - frame, bottom: r.bottom - frame };
            }
        }
        WM_NCHITTEST => return LRESULT(hit_test(hwnd, lp) as isize),
        WM_ACTIVATE => {
            let active = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
            state(|s| s.look.active = active);
            // Don't leave the global shortcuts paused once the user has moved on.
            if !active {
                cancel_recording();
            }
            refresh();
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_SIZE => refresh(),
        WM_TIMER if wp.0 == T_ANIMATE => animate(hwnd),
        WM_TIMER if visible() => refresh(),
        // Closing only hides: the app keeps running in the notification area.
        WM_CLOSE => hide(),
        WM_GETMINMAXINFO => {
            let scale = metrics(hwnd).2;
            let info = &mut *(lp.0 as *mut MINMAXINFO);
            info.ptMinTrackSize = POINT { x: (MIN_W * scale) as i32, y: (MIN_H * scale) as i32 };
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = position(hwnd, lp);
            click(hwnd, x, y);
        }
        WM_LBUTTONUP => {
            if state(|s| s.drag.take()).is_some() {
                let _ = ReleaseCapture();
            }
        }
        WM_RBUTTONUP => {
            let (x, y) = position(hwnd, lp);
            context_menu(hwnd, x, y);
        }
        WM_MOUSEMOVE => {
            let (x, y) = position(hwnd, lp);
            state(|s| s.look.hover = Some((x, y)));
            let size = size_of::<TRACKMOUSEEVENT>() as u32;
            let mut track = TRACKMOUSEEVENT { cbSize: size, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut track);
            drag(hwnd, y);
        }
        WM_MOUSELEAVE_MSG => {
            state(|s| s.look.hover = None);
            refresh();
        }
        WM_MOUSEWHEEL if !state(|s| s.look.settings) => {
            let notches = (wp.0 >> 16) as i16 as f32 / 120.0;
            state(|s| s.scroll_target -= notches * ROW);
            glide(hwnd);
        }
        // While recording, every key belongs to the editor, including Alt combinations.
        WM_KEYDOWN | WM_SYSKEYDOWN if recording() => {
            let repeated = lp.0 & (1 << 30) != 0;
            if !repeated {
                record(wp.0 as u32);
            }
        }
        WM_KEYUP | WM_SYSKEYUP if recording() => {
            // Print Screen only reports being released.
            if wp.0 == VK_SNAPSHOT.0 as usize {
                record(wp.0 as u32);
            }
            refresh();
        }
        WM_CHAR | WM_SYSCHAR if recording() => {}
        WM_KEYDOWN => key_down(VIRTUAL_KEY(wp.0 as u16)),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}
