//! A small toast next to the cursor that fades out on its own. Clicks pass through it.

use std::cell::{OnceCell, RefCell};
use std::time::Instant;

use windows::core::w;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::fx::{self, Spring};
use super::gfx::{self, font, Align, Bitmap, Color, Rect, Shape, Text, ACCENT, WHITE};
use crate::sys::ocr::Image;
use crate::sys::win;

const MAX_WIDTH: f32 = 360.0;
const PADDING: f32 = 15.0;
const RADIUS: f32 = 6.0;
/// Transparent border around the pane, leaving room for its shadow.
const MARGIN: f32 = 16.0;
const HOLD: f32 = 1.6;
const FADE: f32 = 0.25;
const RISE: f32 = 8.0;
const TIMER: usize = 1;

struct Shown {
    bitmap: Bitmap,
    x: i32,
    y: i32,
    scale: f32,
    since: Instant,
    last_frame: Instant,
    rise: Spring,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = RefCell::default();
    static WINDOW: OnceCell<HWND> = OnceCell::default();
}

fn window() -> HWND {
    WINDOW.with(|w| {
        *w.get_or_init(|| {
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            win::create_window(w!("ZooompileHud"), Some(wndproc), ex, WS_POPUP)
        })
    })
}

pub struct Toast {
    title: Text,
    body: Option<Text>,
    /// Size including the shadow margin.
    width: f32,
    height: f32,
}

impl Toast {
    pub fn new(title: &str, body: &str) -> Option<Toast> {
        let inner = MAX_WIDTH - PADDING * 2.0;
        let title = gfx::layout(title, font(14.0, 600), inner, 1, Align::Left).ok()?;
        let body = (!body.is_empty()).then(|| gfx::layout(body, font(12.5, 400), inner, 4, Align::Left).ok()).flatten();
        // The title sits 13 units further right, after the accent bar.
        let text_width = (title.width + 13.0).max(body.as_ref().map_or(0.0, |t| t.width.ceil()));
        let width = text_width + (PADDING + MARGIN) * 2.0;
        let height = title.height + body.as_ref().map_or(0.0, |t| t.height + 3.0) + PADDING * 1.6 + MARGIN * 2.0;
        Some(Toast { title, body, width, height })
    }

    /// Draws the toast over a frosted copy of what is behind it.
    pub fn render(&self, behind: Option<&Image>, scale: f32) -> Option<Bitmap> {
        let bitmap = Bitmap::scaled(self.width, self.height, scale).ok()?;
        bitmap
            .draw(scale, |p| {
                let pane = Rect::new(MARGIN, MARGIN, self.width - MARGIN * 2.0, self.height - MARGIN * 2.0);
                p.shadow(pane, RADIUS, 11.0, 0.34);
                let Some(shape) = Shape::rounded(pane, RADIUS) else { return };
                let area = Rect::new(0.0, 0.0, self.width, self.height);
                match behind.and_then(|image| p.image_brush(image, area, &Matrix3x2::identity())) {
                    Some(b) => {
                        p.fill_image(&shape, &b);
                        p.fill_shape(&shape, Color::rgb(0x0C0F17).alpha(0.90));
                    }
                    None => p.fill_shape(&shape, Color::rgb(0x1B1E27).alpha(0.95)),
                }
                p.stroke(pane.inflate(-0.5), RADIUS, WHITE.alpha(0.16), 1.0);
                let (x, y) = (MARGIN + PADDING, MARGIN + PADDING * 0.8);
                p.fill(Rect::new(x, y + 3.0, 3.0, self.title.height - 6.0), 1.5, ACCENT);
                p.shadowed_text(&self.title, x + 13.0, y, WHITE);
                if let Some(t) = &self.body {
                    p.shadowed_text(t, x, y + self.title.height + 3.0, WHITE.alpha(0.86));
                }
            })
            .ok()?;
        Some(bitmap)
    }
}

pub fn show(title: &str, body: &str) {
    let hwnd = window();
    // Hide the previous toast so it doesn't show up in the new backdrop.
    if SHOWN.with_borrow(Option::is_some) {
        hide();
        win::flush_compositor();
    }
    let mouse = win::cursor();
    let (scale, area) = win::monitor(mouse);
    let Some(toast) = Toast::new(title, body) else { return };
    let (w, h) = ((toast.width * scale).ceil() as i32, (toast.height * scale).ceil() as i32);
    let offset = (6.0 * scale) as i32;
    let x = (mouse.x + offset).min(area.right - w).max(area.left);
    let y = (mouse.y + offset).min(area.bottom - h).max(area.top);
    let behind = Bitmap::from_screen(x, y, w, h).ok().map(|mut b| fx::frost(&b.crop(0, 0, w, h), 4, 3));
    let Some(bitmap) = toast.render(behind.as_ref(), scale) else { return };
    bitmap.present_layered(hwnd, x, y + (RISE * scale) as i32, 0.0);
    let now = Instant::now();
    SHOWN.set(Some(Shown { bitmap, x, y, scale, since: now, last_frame: now, rise: Spring::default() }));
    win::show_topmost(hwnd);
    win::set_timer(hwnd, TIMER, 10);
}

pub fn hide() {
    if SHOWN.take().is_some() {
        win::kill_timer(window(), TIMER);
        win::show(window(), SW_HIDE);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != WM_TIMER {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let finished = SHOWN.with_borrow_mut(|s| {
        let Some(s) = s.as_mut() else { return false };
        let age = s.since.elapsed().as_secs_f32();
        let dt = s.last_frame.elapsed().as_secs_f32().min(0.05);
        s.last_frame = Instant::now();
        // Springs up into place, rests, then fades.
        let before = s.rise.value;
        s.rise.step(1.0, 0.32, 0.72, dt, 0.002);
        if s.rise.value != before || age > HOLD {
            let fade = ((age - HOLD) / FADE).clamp(0.0, 1.0);
            let y = s.y + ((1.0 - s.rise.value) * RISE * s.scale) as i32;
            s.bitmap.present_layered(hwnd, s.x, y, s.rise.value * (1.0 - fade));
        }
        age > HOLD + FADE
    });
    if finished {
        hide();
    }
    LRESULT(0)
}
