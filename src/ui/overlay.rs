//! Area selection: freeze the screen, let the user drag a rectangle over it, return those pixels.

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::gfx::{self, font, Align, Bitmap, Color, Rect, WHITE};
use crate::sys::{input, win};

/// A floating label and where to draw it, in overlay coordinates.
struct Label {
    bitmap: Bitmap,
    at: POINT,
}

impl Label {
    fn new(text: &str, scale: f32) -> Option<Label> {
        let t = gfx::layout(text, font(13.0, 600), 600.0, 1, Align::Left).ok()?;
        let (w, h) = (t.width.ceil() + 32.0, 32.0);
        let bitmap = Bitmap::scaled(w, h, scale).ok()?;
        bitmap
            .draw(scale, |p| {
                let r = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
                p.fill(r, 4.0, Color::rgb(0x1C1D20).alpha(0.94));
                p.stroke(r, 4.0, WHITE.alpha(0.18), 1.0);
                p.draw_text(&t, 16.0, (h - t.height) / 2.0, WHITE);
            })
            .ok()?;
        Some(Label { bitmap, at: POINT::default() })
    }

    fn bounds(&self) -> RECT {
        let (x, y) = (self.at.x, self.at.y);
        RECT { left: x, top: y, right: x + self.bitmap.width, bottom: y + self.bitmap.height }
    }

    fn blend(&self, dc: HDC) {
        let function = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (b, at) = (&self.bitmap, self.at);
        unsafe {
            let _ = GdiAlphaBlend(dc, at.x, at.y, b.width, b.height, b.dc, 0, 0, b.width, b.height, function);
        }
    }
}

struct Selection {
    hwnd: HWND,
    shot: Bitmap,
    dimmed: Bitmap,
    back: Bitmap,
    start: Option<POINT>,
    end: POINT,
    scale: f32,
    /// "Drag to select", shown until the drag starts.
    hint: Option<Label>,
    /// Size of the selection, following its corner.
    badge: Option<Label>,
}

thread_local! {
    static SELECTION: RefCell<Option<Selection>> = RefCell::default();
}

pub fn active() -> bool {
    SELECTION.with_borrow(Option::is_some)
}

pub fn start() {
    if active() {
        return;
    }
    let metric = |m| unsafe { GetSystemMetrics(m) };
    let (x, y) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
    let (w, h) = (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN));
    win::flush_compositor();
    let prepared = Bitmap::from_screen(x, y, w, h).and_then(|mut shot| {
        let mut dimmed = Bitmap::new(w, h)?;
        dimmed.pixels().copy_from_slice(shot.pixels());
        for pixel in dimmed.pixels().chunks_exact_mut(4) {
            for v in &mut pixel[..3] {
                *v = (*v as u16 * 5 / 8) as u8;
            }
        }
        Ok((shot, dimmed, Bitmap::new(w, h)?))
    });
    let (shot, dimmed, back) = match prepared {
        Ok(v) => v,
        Err(e) => {
            win::log(&format!("screen capture failed: {e}"));
            return crate::app::capture_finished(None, "Screen capture failed");
        }
    };

    let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    let hwnd = win::create_window(w!("ZooompileCapture"), Some(wndproc), ex, WS_POPUP);
    // The hint sits near the top of the monitor the pointer is on.
    let (scale, area) = win::monitor(win::cursor());
    let hint = Label::new("Drag to select text  \u{b7}  Esc to cancel", scale).map(|mut label| {
        let left = (area.left + area.right - label.bitmap.width) / 2 - x;
        label.at = POINT { x: left, y: area.top + (24.0 * scale) as i32 - y };
        label
    });
    let end = POINT::default();
    SELECTION.set(Some(Selection { hwnd, shot, dimmed, back, start: None, end, scale, hint, badge: None }));
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
        input::force_foreground(hwnd);
        let _ = SetFocus(hwnd);
    }
}

/// Closes the overlay. `region` is in overlay coordinates.
fn finish(region: Option<RECT>) {
    // Take the state first: destroying the window re-enters the window procedure.
    let Some(mut sel) = SELECTION.take() else { return };
    let image = region.map(|r| sel.shot.crop(r.left, r.top, r.right - r.left, r.bottom - r.top));
    unsafe {
        let _ = ReleaseCapture();
        let _ = DestroyWindow(sel.hwnd);
    }
    crate::app::capture_finished(image, "Capture cancelled");
}

fn between(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}

fn grow(r: RECT, by: i32) -> RECT {
    RECT { left: r.left - by, top: r.top - by, right: r.right + by, bottom: r.bottom + by }
}

/// Moves the selection to `p`; returns the area that needs repainting.
fn drag(s: &mut Selection, p: POINT) -> Option<RECT> {
    let start = s.start?;
    let (old, new) = (between(start, s.end), between(start, p));
    s.end = p;
    let old_badge = s.badge.take().map(|b| b.bounds());
    let size = format!("{} \u{d7} {}", new.right - new.left, new.bottom - new.top);
    s.badge = Label::new(&size, s.scale).map(|mut label| {
        // Below the corner, or inside it when that would leave the screen.
        let (w, h) = (label.bitmap.width, label.bitmap.height);
        let gap = (8.0 * s.scale) as i32;
        let below = new.bottom + gap;
        let y = if below + h <= s.back.height { below } else { new.bottom - h - gap };
        label.at = POINT { x: (new.right - w).clamp(0, (s.back.width - w).max(0)), y };
        label
    });
    let rects = [Some(old), Some(new), old_badge, s.badge.as_ref().map(Label::bounds)];
    let union = rects.into_iter().flatten().reduce(|a, b| RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    });
    union.map(|r| grow(r, 4))
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    SELECTION.with(|s| {
        let Ok(s) = s.try_borrow() else { return };
        let Some(s) = s.as_ref() else { return };
        let copy = |to: HDC, from: HDC, r: RECT| {
            let _ = BitBlt(to, r.left, r.top, r.right - r.left, r.bottom - r.top, from, r.left, r.top, SRCCOPY);
        };
        copy(s.back.dc, s.dimmed.dc, ps.rcPaint);
        if let Some(start) = s.start {
            let selected = between(start, s.end);
            copy(s.back.dc, s.shot.dc, selected);
            // A bright inner line with an accent line around it (colours are 0x00BBGGRR).
            for (by, color) in [(1, 0x00FFFFFF), (2, 0x00FF840A), (3, 0x00FF840A)] {
                let brush = CreateSolidBrush(COLORREF(color));
                FrameRect(s.back.dc, &grow(selected, by), brush);
                let _ = DeleteObject(brush);
            }
        }
        if let Some(label) = if s.start.is_some() { &s.badge } else { &s.hint } {
            label.blend(s.back.dc);
        }
        copy(dc, s.back.dc, ps.rcPaint);
    });
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_CROSS).unwrap_or_default());
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => {
            let p = win::point(lp);
            SELECTION.with_borrow_mut(|s| {
                if let Some(s) = s {
                    (s.start, s.end) = (Some(p), p);
                }
            });
            SetCapture(hwnd);
            // Repaint everything once to remove the hint.
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_MOUSEMOVE => {
            if let Some(r) = SELECTION.with_borrow_mut(|s| s.as_mut().and_then(|s| drag(s, win::point(lp)))) {
                let _ = InvalidateRect(hwnd, Some(&r), false);
            }
        }
        WM_LBUTTONUP => {
            let start = SELECTION.with_borrow(|s| s.as_ref().and_then(|s| s.start));
            if let Some(r) = start.map(|a| between(a, win::point(lp))) {
                // A stray click without a drag counts as cancelling.
                finish((r.right - r.left >= 4 && r.bottom - r.top >= 4).then_some(r));
            }
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => finish(None),
        WM_RBUTTONUP | WM_CLOSE => finish(None),
        WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => finish(None),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}
