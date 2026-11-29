//! Donut "glass" capture picker: hold its shortcut, aim at a slice, release to paste.
//! A quick tap leaves it open: click a slice to paste; Esc, a click outside or the shortcut closes.

use std::cell::{OnceCell, RefCell};
use std::f32::consts::{PI, TAU};
use std::time::Instant;

use windows::core::w;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::fx::{self, Spring};
use super::gfx::{self, font, Align, Bitmap, Color, Painter, Rect, Shape, ACCENT, BLACK, WHITE};
use super::hud;
use crate::data::shortcuts::{self, Action};
use crate::data::store::{Clip, Source};
use crate::sys::ocr::Image;
use crate::sys::{input, win};

const SIZE: f32 = 420.0; // window size
const OUTER: f32 = 172.0; // donut outer radius
const INNER: f32 = 76.0; // donut inner radius (the hole)
const DISC: f32 = INNER - 9.0; // centre disc radius
const GAP: f32 = 3.0; // half the gap between slices
const POP: f32 = 10.0; // how far the hovered slice slides out
const MAX_ITEMS: usize = 8;
const TIMER: usize = 1;

/// Everything that determines how the wheel looks.
#[derive(Default)]
pub struct Wheel {
    pub clips: Vec<Clip>,
    pub hovered: Option<usize>,
    /// The shortcut is still held since opening.
    pub holding: bool,
    pub appear: Spring,
    pub push: [Spring; MAX_ITEMS],
    /// Frosted, refracted copy of the screen behind the ring.
    pub backdrop: Option<Image>,
}

pub fn backdrop(screen: &Image) -> Image {
    fx::lens(&fx::frost(screen, 3, 4), SIZE, &[(0.0, DISC), (INNER, OUTER + POP)])
}

struct Open {
    wheel: Wheel,
    canvas: Bitmap,
    center: POINT,
    scale: f32,
    last_frame: Instant,
    buttons_down: bool,
    closing: Option<Instant>,
    /// What was last drawn once everything stopped moving.
    resting: Option<(Option<usize>, bool)>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = RefCell::default();
    static WINDOW: OnceCell<HWND> = OnceCell::default();
}

fn window() -> HWND {
    WINDOW.with(|w| {
        *w.get_or_init(|| {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            win::create_window(w!("ZooompileRing"), Some(wndproc), ex, WS_POPUP)
        })
    })
}

/// Runs `f` on the ring if it is open and not fading out.
fn with_open<T>(f: impl FnOnce(&mut Open) -> T) -> Option<T> {
    OPEN.with_borrow_mut(|o| o.as_mut().filter(|o| o.closing.is_none()).map(f))
}

/// The ring hotkey was pressed.
pub fn press() {
    match with_open(|o| o.wheel.holding) {
        Some(true) => {} // key repeat
        Some(false) => dismiss(),
        None => open(),
    }
}

fn open() {
    // One slice per screen capture (OCR), newest first.
    let clips: Vec<Clip> =
        crate::app::store(|s| s.clips.iter().filter(|c| c.source == Source::Ocr).take(MAX_ITEMS).cloned().collect());
    if clips.is_empty() {
        let how = match shortcuts::current().label(Action::Capture) {
            Some(keys) => format!("Press {keys} and drag over some text."),
            None => "Use Capture and drag over some text.".into(),
        };
        return hud::show("No captures yet", &how);
    }
    // Drop a ring that is still fading out, and hide it so it isn't in the new backdrop.
    teardown();
    hud::hide();
    win::flush_compositor();

    let center = win::cursor();
    let scale = win::monitor(center).0;
    let px = (SIZE * scale).round() as i32;
    let behind = Bitmap::from_screen(center.x - px / 2, center.y - px / 2, px, px)
        .ok()
        .map(|mut b| backdrop(&b.crop(0, 0, px, px)));
    let Ok(canvas) = Bitmap::new(px, px) else { return };
    let hwnd = window();
    let wheel = Wheel { clips, holding: true, backdrop: behind, ..Wheel::default() };
    let (last_frame, buttons_down) = (Instant::now(), input::mouse_buttons_down());
    OPEN.set(Some(Open { wheel, canvas, center, scale, last_frame, buttons_down, closing: None, resting: None }));
    frame();
    win::show_topmost(hwnd);
    win::set_timer(hwnd, TIMER, 10);
    // Esc closes (temporary global hotkey, only while the ring is open).
    unsafe {
        let _ = RegisterHotKey(hwnd, input::HK_ESCAPE, MOD_NOREPEAT, VK_ESCAPE.0 as u32);
    }
}

/// Fades the ring out.
pub fn dismiss() {
    let started = with_open(|o| {
        o.closing = Some(Instant::now());
        o.last_frame = Instant::now();
        o.wheel.holding = false;
    });
    if started.is_some() {
        unsafe {
            let _ = UnregisterHotKey(window(), input::HK_ESCAPE);
        }
    }
}

/// Removes the ring immediately, without the fade.
pub fn teardown() {
    dismiss();
    if OPEN.take().is_some() {
        win::kill_timer(window(), TIMER);
        win::show(window(), SW_HIDE);
    }
}

/// Which slice the pointer at (dx, dy) from the centre aims at, y pointing down.
fn slice_at(dx: f32, dy: f32, n: usize, holding: bool) -> Option<usize> {
    let dist = dx.hypot(dy);
    // While the keys are held, any distance counts: flick toward a slice and let go.
    if n == 0 || dist <= DISC || (!holding && dist >= OUTER + POP + 20.0) {
        return None;
    }
    let angle = dy.atan2(dx) + PI / 2.0; // 0 = straight up, clockwise
    Some(((angle / (TAU / n as f32)).round() as i32).rem_euclid(n as i32) as usize)
}

fn update_hover() {
    let mouse = win::cursor();
    with_open(|o| {
        let delta = |a: i32, b: i32| (a - b) as f32 / o.scale;
        let (dx, dy) = (delta(mouse.x, o.center.x), delta(mouse.y, o.center.y));
        o.wheel.hovered = slice_at(dx, dy, o.wheel.clips.len(), o.wheel.holding);
    });
}

/// Paste the hovered slice, or close if the pointer is on the centre or outside.
fn click() {
    update_hover();
    let picked = with_open(|o| o.wheel.hovered.and_then(|h| o.wheel.clips.get(h)).map(|c| c.id));
    dismiss();
    if let Some(Some(id)) = picked {
        crate::app::paste_later(id);
    }
}

/// Keys let go: paste the hovered slice, otherwise leave the ring open.
fn release() {
    update_hover();
    let hovered = with_open(|o| {
        o.wheel.holding = false;
        o.wheel.hovered
    })
    .flatten();
    win::log(&format!("release: slice {}", hovered.map_or("none".into(), |h| (h + 1).to_string())));
    if hovered.is_some() {
        click();
    }
}

fn tick() {
    update_hover();
    let down = input::mouse_buttons_down();
    let state = with_open(|o| (o.wheel.holding, std::mem::replace(&mut o.buttons_down, down)));
    if let Some((holding, was_down)) = state {
        if holding && !shortcuts::current().get(Action::Wheel).is_some_and(input::shortcut_held) {
            release();
        } else if down && !was_down {
            // Covers clicks both on the ring and anywhere else on screen.
            click();
        }
    }
    frame();
}

/// Advances the animation and redraws, but only while something is changing.
fn frame() {
    let hwnd = window();
    let finished = OPEN.with_borrow_mut(|o| {
        let Some(o) = o.as_mut() else { return false };
        let state = (o.wheel.hovered, o.wheel.holding);
        let dt = o.last_frame.elapsed().as_secs_f32().min(0.05);
        o.last_frame = Instant::now();
        if o.closing.is_none() && o.resting == Some(state) {
            return false;
        }
        let fade = o.closing.map_or(0.0, |t| t.elapsed().as_secs_f32() / 0.14);
        if fade >= 1.0 {
            return true;
        }
        let target = if o.closing.is_some() { 0.0 } else { 1.0 };
        let mut still = o.wheel.appear.step(target, 0.36, 0.72, dt, 0.002);
        for (i, s) in o.wheel.push.iter_mut().enumerate() {
            let goal = if o.wheel.hovered == Some(i) { 1.0 } else { 0.0 };
            still &= s.step(goal, 0.24, 0.68, dt, 0.004);
        }
        if o.canvas.draw(o.scale, |p| draw(p, &o.wheel)).is_ok() {
            let opacity = if o.closing.is_some() { 1.0 - fade } else { o.wheel.appear.value };
            let half = o.canvas.width / 2;
            o.canvas.present_layered(hwnd, o.center.x - half, o.center.y - half, opacity);
        }
        o.resting = (still && o.closing.is_none()).then_some(state);
        false
    });
    if finished {
        teardown();
    }
}

/// One piece of glass: backdrop, smoke for contrast, optional tint, sheen and rim light.
fn piece(p: &Painter, behind: Option<&windows::Win32::Graphics::Direct2D::ID2D1BitmapBrush>, s: &Shape, lit: bool) {
    match behind {
        Some(brush) => p.fill_image(s, brush),
        None => p.fill_shape(s, Color::rgb(0x2A2D34)),
    }
    p.fill_shape(s, Color::rgb(0x0B0E16).alpha(0.38));
    if lit {
        p.fill_gradient(s, (0.2, 0.0), (0.8, 1.0), &[(0.0, ACCENT.alpha(0.82)), (1.0, ACCENT.alpha(0.55))]);
    }
    fx::pane(p, s, if lit { 1.5 } else { 1.0 });
}

pub fn draw(p: &Painter, wheel: &Wheel) {
    let c = SIZE / 2.0;
    let appear = wheel.appear.value;
    let n = wheel.clips.len();
    let full = n == 1;
    let span = TAU / n.max(1) as f32;
    let label_r = (INNER + OUTER) / 2.0;
    // Label box: as wide as the slice allows at the label radius, never wider than the ring is thick.
    let label_w = (label_r * span.min(PI) * 0.75).clamp(56.0, OUTER - INNER - 6.0);
    let lines = if n <= 2 { 4 } else { 3 };

    p.transformed(c, c, 0.55 + 0.45 * appear, -25.0 * (1.0 - appear), |inverse: &Matrix3x2| {
        // Ambient shadow lifting the ring off the screen.
        let shade = |a: f32| BLACK.alpha(a);
        let stops =
            [(0.0, shade(0.0)), (0.30, shade(0.0)), (0.44, shade(0.26)), (0.80, shade(0.28)), (1.0, shade(0.0))];
        p.radial(c, c + 8.0, c - 8.0, &stops);
        let behind = wheel.backdrop.as_ref().and_then(|b| p.image_brush(b, Rect::new(0.0, 0.0, SIZE, SIZE), inverse));

        for (i, clip) in wheel.clips.iter().enumerate() {
            let mid = if full { -PI / 2.0 } else { -PI / 2.0 + span * i as f32 };
            let hovered = wheel.hovered == Some(i);
            let push = if full { 0.0 } else { POP * wheel.push[i].value };
            let (cx, cy) = (c + mid.cos() * push, c + mid.sin() * push);
            let Some(slice) = Shape::donut(cx, cy, mid, span, INNER, OUTER, GAP) else { continue };
            if hovered {
                p.stroke_shape(&slice, ACCENT.alpha(0.24), 7.0);
            }
            piece(p, behind.as_ref(), &slice, hovered);

            let number = gfx::layout(&(i + 1).to_string(), font(10.0, 700), label_w, 1, Align::Center);
            let flat = clip.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let weight = if hovered { 600 } else { 400 };
            let text = gfx::layout(&flat, font(11.0, weight), label_w, lines, Align::Center);
            if let (Ok(number), Ok(text)) = (number, text) {
                let total = number.height + 2.0 + text.height;
                let (x, y) = (cx + mid.cos() * label_r - label_w / 2.0, cy + mid.sin() * label_r - total / 2.0);
                p.shadowed_text(&number, x, y, WHITE.alpha(if hovered { 0.95 } else { 0.6 }));
                p.shadowed_text(&text, x, y + number.height + 2.0, WHITE);
            }
        }

        if let Some(disc) = Shape::circle(c, c, DISC) {
            piece(p, behind.as_ref(), &disc, false);
        }
        let width = DISC * 2.0 - 22.0;
        let (top, top_font, top_lines, bottom) = match wheel.hovered.and_then(|h| wheel.clips.get(h)) {
            Some(clip) => {
                let hint = if wheel.holding { "Release to paste" } else { "Click to paste" };
                (clip.text.clone(), font(11.5, 500), 5, hint.to_string())
            }
            None => {
                let plural = if n == 1 { "" } else { "s" };
                (n.to_string(), font(30.0, 300), 1, format!("capture{plural}\nesc to close"))
            }
        };
        let top = gfx::layout(&top, top_font, width, top_lines, Align::Center);
        let bottom = gfx::layout(&bottom, font(9.5, 600), width, 2, Align::Center);
        if let (Ok(top), Ok(bottom)) = (top, bottom) {
            let (x, y) = (c - width / 2.0, c - (top.height + 3.0 + bottom.height) / 2.0);
            p.shadowed_text(&top, x, y, WHITE);
            p.shadowed_text(&bottom, x, y + top.height + 3.0, WHITE.alpha(0.62));
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Never take focus: the app being pasted into must keep it.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => tick(),
        WM_HOTKEY if wp.0 as i32 == input::HK_ESCAPE => dismiss(),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => click(),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_are_picked_clockwise_from_the_top() {
        let at = |dx, dy, n| slice_at(dx, dy, n, false);
        assert_eq!([at(0.0, -100.0, 4), at(100.0, 0.0, 4)], [Some(0), Some(1)]);
        assert_eq!([at(0.0, 100.0, 4), at(-100.0, 0.0, 4)], [Some(2), Some(3)]);
        assert_eq!(at(-5.0, -100.0, 8), Some(0));
    }

    #[test]
    fn centre_selects_nothing_and_far_only_counts_while_held() {
        assert_eq!(slice_at(10.0, 10.0, 4, true), None);
        assert_eq!(slice_at(500.0, 0.0, 4, false), None);
        assert_eq!(slice_at(500.0, 0.0, 4, true), Some(1));
    }
}
