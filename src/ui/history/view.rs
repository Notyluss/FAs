//! How the history window looks. Drawing also reports what can be clicked and where, so
//! each control's position is written down only once.

use crate::data::shortcuts::{modifier_label, Action, Bindings, TapKeys};
use crate::data::store::{self, Source, Store};
use crate::ui::gfx::{self, font, Align, Color, Painter, Rect, BLACK, WHITE};

const TITLEBAR: f32 = 40.0;
pub const TOOLBAR: f32 = TITLEBAR + 52.0; // title bar plus command bar
const FOOTER: f32 = 32.0;
pub const ROW: f32 = 74.0; // card height plus the gap below it
const CARD: f32 = 68.0;
const LIST_PAD: f32 = 8.0;
const SETTING_ROW: f32 = 52.0;
const MARGIN: f32 = 16.0;
const RADIUS: f32 = 4.0;

// Text opacities and neutral surface colours.
const PRIMARY: f32 = 0.94;
const SECONDARY: f32 = 0.60;
const SURFACE: f32 = 0.045;
const SURFACE_HOVER: f32 = 0.08;
const BORDER: f32 = 0.085;
const BLUE: Color = Color::rgb(0x2F6FEB);
const LIGHT_BLUE: Color = Color::rgb(0x6EA2FF);
const RED: Color = Color::rgb(0xC42B1C);

/// What clicking something does.
#[derive(Clone, Copy, PartialEq)]
pub enum Cmd {
    Close,
    Minimize,
    Zoom,
    Capture,
    Older,
    Newer,
    ClearWheel,
    ClearAll,
    Settings,
    Done,
    Select(usize),
    Delete(usize),
    Record(Action),
    Unbind(Action),
    Tap,
    Reset,
}

/// Everything about the window's appearance that isn't in the store.
#[derive(Clone, Copy, Default)]
pub struct Look {
    pub width: f32,
    pub height: f32,
    pub scroll: f32,
    /// Position of the selection highlight, in rows (fractional while gliding).
    pub selection: f32,
    pub hover: Option<(f32, f32)>,
    pub active: bool,
    /// True when Windows draws a blurred backdrop behind us.
    pub translucent: bool,
    pub maximized: bool,
    /// Showing the shortcut editor instead of the clips.
    pub settings: bool,
    /// The action whose new shortcut is being recorded, and the modifiers held so far.
    pub recording: Option<Action>,
    pub held: u32,
    pub bindings: Bindings,
}

pub fn list_area(width: f32, height: f32) -> Rect {
    Rect::new(0.0, TOOLBAR, width, (height - TOOLBAR - FOOTER).max(0.0))
}

pub fn max_scroll(count: usize, height: f32) -> f32 {
    (count as f32 * ROW + LIST_PAD * 2.0 - (ROW - CARD) - list_area(0.0, height).h).max(0.0)
}

pub fn thumb(width: f32, height: f32, count: usize, scroll: f32) -> Option<Rect> {
    let max = max_scroll(count, height);
    let area = list_area(width, height).inflate(-4.0);
    let size = (area.h * area.h / (area.h + max)).max(30.0).min(area.h);
    let at = (scroll / max).clamp(0.0, 1.0);
    (max > 0.0).then(|| Rect::new(width - 11.0, area.y + (area.h - size) * at, 5.0, size))
}

fn ago(date: u64, now: u64) -> String {
    let s = now.saturating_sub(date);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} hr ago", s / 3600),
        86_400..172_800 => "yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

// ---- Building blocks ------------------------------------------------------------------

fn viewfinder(p: &Painter, cx: f32, cy: f32, half: f32, c: Color, width: f32) {
    let arm = half * 0.55;
    for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let (x, y) = (cx + sx * half, cy + sy * half);
        p.lines(&[(x, y - sy * arm), (x, y), (x - sx * arm, y)], c, width);
    }
    for (dy, right) in [(-0.35, 0.45), (0.0, 0.45), (0.35, 0.05)] {
        p.lines(&[(cx - half * 0.45, cy + dy * half), (cx + half * right, cy + dy * half)], c, width * 0.8);
    }
}

fn cross(p: &Painter, (cx, cy): (f32, f32), r: f32, c: Color, width: f32) {
    p.lines(&[(cx - r, cy - r), (cx + r, cy + r)], c, width);
    p.lines(&[(cx + r, cy - r), (cx - r, cy + r)], c, width);
}

/// A flat surface with a one-pixel border.
fn panel(p: &Painter, r: Rect, fill: Color, border: Color) {
    p.fill(r, RADIUS, fill);
    p.stroke(r.inflate(-0.5), RADIUS, border, 1.0);
}

fn text(p: &Painter, s: &str, r: Rect, size: f32, weight: i32, opacity: f32) {
    p.label(s, r, font(size, weight), WHITE.alpha(opacity), Align::Left);
}

fn centred(p: &Painter, s: &str, r: Rect, size: f32, weight: i32, opacity: f32) {
    p.label(s, r, font(size, weight), WHITE.alpha(opacity), Align::Center);
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Primary,
    Secondary,
    Danger,
}

/// The painter plus the clickable areas collected so far.
struct Canvas<'a> {
    p: &'a Painter,
    look: &'a Look,
    hits: Vec<(Rect, Cmd)>,
}

impl Canvas<'_> {
    fn hovering(&self, r: Rect) -> bool {
        self.look.hover.is_some_and(|(x, y)| r.contains(x, y))
    }

    /// Registers a clickable area and returns whether the pointer is over it.
    fn hit(&mut self, r: Rect, cmd: Cmd) -> bool {
        self.hits.push((r, cmd));
        self.hovering(r)
    }

    fn button(&mut self, r: Rect, cmd: Cmd, label: &str, style: Style, enabled: bool) {
        let hover = self.hit(r, cmd) && enabled;
        match style {
            Style::Primary => self.p.fill(r, RADIUS, if hover { Color::rgb(0x4A84F0) } else { BLUE }),
            Style::Danger if hover => panel(self.p, r, RED.alpha(0.28), Color::rgb(0xFF6B5E).alpha(0.5)),
            _ => {
                let fill = if hover { SURFACE_HOVER } else { SURFACE };
                panel(self.p, r, WHITE.alpha(fill), WHITE.alpha(BORDER));
            }
        }
        let weight = if style == Style::Primary { 600 } else { 400 };
        centred(self.p, label, r, 12.5, weight, if enabled { PRIMARY } else { 0.32 });
    }

    /// A small square × that turns red under the pointer.
    fn remove_button(&mut self, r: Rect, cmd: Cmd, idle: f32) {
        let over = self.hit(r, cmd);
        if over {
            self.p.fill(r, RADIUS, RED);
        }
        cross(self.p, r.center(), 4.0, WHITE.alpha(if over { 1.0 } else { idle }), 1.2);
    }

    // ---- Sections ---------------------------------------------------------------------

    fn title_bar(&mut self) {
        let (p, look) = (self.p, self.look);
        let dim = if look.active { 1.0 } else { 0.5 };
        viewfinder(p, MARGIN + 7.0, TITLEBAR / 2.0, 7.0, LIGHT_BLUE.alpha(dim), 1.4);
        text(p, "Zooompile", Rect::new(MARGIN + 24.0, 0.0, 200.0, TITLEBAR), 12.5, 400, 0.85 * dim);

        for (i, cmd) in [Cmd::Minimize, Cmd::Zoom, Cmd::Close].into_iter().enumerate() {
            let r = Rect::new(look.width - (3 - i) as f32 * 46.0, 0.0, 46.0, TITLEBAR);
            let hover = self.hit(r, cmd);
            if hover {
                p.fill(r, 0.0, if cmd == Cmd::Close { RED } else { WHITE.alpha(SURFACE_HOVER) });
            }
            let ink = WHITE.alpha(if hover { 1.0 } else { 0.85 * dim });
            let (cx, cy) = r.center();
            match cmd {
                Cmd::Minimize => p.lines(&[(cx - 5.0, cy), (cx + 5.0, cy)], ink, 1.0),
                Cmd::Zoom if look.maximized => {
                    p.stroke(Rect::new(cx - 5.0, cy - 3.0, 8.0, 8.0), 1.0, ink, 1.0);
                    p.lines(&[(cx - 3.0, cy - 5.0), (cx + 5.0, cy - 5.0), (cx + 5.0, cy + 3.0)], ink, 1.0);
                }
                Cmd::Zoom => p.stroke(Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0), 1.0, ink, 1.0),
                _ => cross(p, (cx, cy), 5.0, ink, 1.0),
            }
        }
    }

    fn command_bar(&mut self, store: &Store) {
        let (p, width) = (self.p, self.look.width);
        let command = |x: f32, w: f32| Rect::new(x, TITLEBAR + 10.0, w, 32.0);
        let right = |from_right: f32, w: f32| command(width - MARGIN - from_right, w);
        if self.look.settings {
            text(p, "Keyboard shortcuts", command(MARGIN, 300.0), 17.0, 600, PRIMARY);
            self.button(right(84.0, 84.0), Cmd::Done, "Done", Style::Primary, true);
        } else {
            let any = !store.clips.is_empty();
            let captures = store.capture_count();
            let capture = command(MARGIN, 108.0);
            self.button(capture, Cmd::Capture, "", Style::Primary, true);
            viewfinder(p, capture.x + 21.0, capture.center().1, 6.5, WHITE, 1.4);
            let label = Rect::new(capture.x + 34.0, capture.y, capture.w - 40.0, capture.h);
            centred(p, "Capture", label, 12.5, 600, 1.0);

            // Previous, position and next share one outlined group.
            panel(p, command(132.0, 120.0), WHITE.alpha(SURFACE), WHITE.alpha(BORDER));
            let position = if any { format!("{} / {}", store.index + 1, store.clips.len()) } else { "0 / 0".into() };
            centred(p, &position, command(164.0, 56.0), 12.0, 400, SECONDARY + 0.2);
            for (x, cmd, d) in [(132.0, Cmd::Older, -1.0), (220.0, Cmd::Newer, 1.0)] {
                let r = command(x, 32.0);
                if self.hit(r, cmd) && any {
                    p.fill(r.inflate(-2.0), RADIUS - 1.0, WHITE.alpha(SURFACE_HOVER));
                }
                let (cx, cy) = r.center();
                let ink = WHITE.alpha(if any { PRIMARY } else { 0.32 });
                p.lines(&[(cx - 2.0 * d, cy - 4.0), (cx + 2.0 * d, cy), (cx - 2.0 * d, cy + 4.0)], ink, 1.3);
            }

            let wheel = format!("Clear wheel ({captures})");
            self.button(right(320.0, 124.0), Cmd::ClearWheel, &wheel, Style::Secondary, captures > 0);
            self.button(right(188.0, 80.0), Cmd::ClearAll, "Clear all", Style::Danger, any);
            self.button(right(100.0, 100.0), Cmd::Settings, "Shortcuts", Style::Secondary, true);
        }
        p.fill(Rect::new(0.0, TOOLBAR - 1.0, width, 1.0), 0.0, WHITE.alpha(BORDER));
    }

    fn cards(&mut self, store: &Store) {
        let (p, look) = (self.p, self.look);
        let area = list_area(look.width, look.height);
        let card = |row: f32| {
            let y = TOOLBAR + LIST_PAD + row * ROW - look.scroll;
            Rect::new(MARGIN, y, look.width - MARGIN * 2.0, CARD)
        };
        let now = store::now();
        let first = ((look.scroll / ROW).max(0.0) as usize).saturating_sub(1);
        let visible = || {
            let rows = store.clips.iter().enumerate().skip(first).map(|(i, clip)| (i, clip, card(i as f32)));
            rows.take_while(|(_, _, r)| r.y < area.y + area.h)
        };
        p.clipped(area, || {
            let over = |r: Rect| self.hovering(r.clip(area));
            for (_, _, r) in visible() {
                let fill = if over(r) { SURFACE_HOVER } else { SURFACE };
                panel(p, r, WHITE.alpha(fill), WHITE.alpha(BORDER));
            }
            // The selection highlight slides between rows.
            if !store.clips.is_empty() {
                let r = card(look.selection);
                panel(p, r, BLUE.alpha(0.20), BLUE.alpha(0.85));
                p.fill(Rect::new(r.x + 1.0, r.y + 12.0, 3.0, r.h - 24.0), 1.5, LIGHT_BLUE);
            }
            for (i, clip, r) in visible() {
                let number = Rect::new(r.x + 8.0, r.y + 10.0, 36.0, 19.0);
                centred(p, &(i + 1).to_string(), number, 12.0, 600, if i == store.index { PRIMARY } else { 0.42 });

                let x = r.x + 52.0;
                // Skipping blank lines keeps them from wasting the two preview rows.
                let lines = clip.text.lines().map(str::trim_end).filter(|l| !l.is_empty());
                let preview: Vec<&str> = lines.take(2).collect();
                if let Ok(t) = gfx::layout(&preview.join("\n"), font(13.0, 400), r.w - 100.0, 2, Align::Left) {
                    // A single line is centred in the space the two rows would take.
                    let y = if preview.len() == 1 && t.height < 24.0 { r.y + 12.0 } else { r.y + 7.0 };
                    p.draw_text(&t, x, y, WHITE.alpha(PRIMARY));
                }
                let kind = if clip.source == Source::Ocr { "Screen capture" } else { "Copied" };
                let meta = format!("{kind}  \u{b7}  {}", ago(clip.date, now));
                let line = Rect::new(x, r.y + r.h - 23.0, r.w - 100.0, 17.0);
                text(p, &meta, line, 11.0, 400, SECONDARY - 0.08);

                self.hits.push((r.clip(area), Cmd::Select(i)));
                if self.hovering(r.clip(area)) {
                    let delete = Rect::new(r.x + r.w - 36.0, r.y + 8.0, 26.0, 26.0);
                    self.remove_button(delete, Cmd::Delete(i), 0.7);
                }
            }
        });
        if let Some(t) = thumb(look.width, look.height, store.clips.len(), look.scroll) {
            let opacity = if self.hovering(t.inflate(4.0)) { 0.42 } else { 0.20 };
            p.fill(t, 2.0, WHITE.alpha(opacity));
        }
    }

    fn empty(&mut self) {
        let (p, look) = (self.p, self.look);
        let area = list_area(look.width, look.height);
        let mid = area.center().1;
        viewfinder(p, look.width / 2.0, mid - 44.0, 18.0, WHITE.alpha(0.45), 1.8);
        let line = |y: f32| Rect::new(0.0, y, look.width, 20.0);
        centred(p, "No clips yet", line(mid - 6.0), 16.0, 600, PRIMARY);
        let how = match look.bindings.label(Action::Capture) {
            Some(keys) => format!("Press {keys} and drag over any text on screen,"),
            None => "Click Capture and drag over any text on screen,".into(),
        };
        centred(p, &how, line(mid + 22.0), 12.5, 400, SECONDARY);
        centred(p, "or copy something with Ctrl+C.", line(mid + 41.0), 12.5, 400, SECONDARY);
    }

    /// One row per action, then the tap gesture, then "Restore defaults".
    fn editor(&mut self) {
        let (p, look) = (self.p, self.look);
        let row = |i: usize| {
            let y = TOOLBAR + LIST_PAD + i as f32 * SETTING_ROW;
            Rect::new(MARGIN, y, look.width - MARGIN * 2.0, SETTING_ROW - 6.0)
        };
        for (i, action) in Action::ALL.into_iter().map(Some).chain([None]).enumerate() {
            let r = row(i);
            panel(p, r, WHITE.alpha(SURFACE), WHITE.alpha(BORDER));
            let (name, description) = match action {
                Some(a) => (a.name(), a.description()),
                None => ("Tap to open window", "Press and release two modifiers; click to change"),
            };
            let field = Rect::new(r.x + r.w - 244.0, r.y + 8.0, 196.0, 30.0);
            let title = Rect::new(r.x + 14.0, r.y + 5.0, field.x - r.x - 26.0, 19.0);
            text(p, name, title, 13.0, 600, PRIMARY);
            text(p, description, title.offset(0.0, 18.0), 11.0, 400, SECONDARY);

            let recording = action.is_some() && look.recording == action;
            let (keys, opacity) = match action {
                _ if recording && look.held == 0 => ("Press keys\u{2026}".into(), 1.0),
                _ if recording => (format!("{}+\u{2026}", modifier_label(look.held)), 1.0),
                Some(a) => look.bindings.label(a).map_or(("Not set".into(), 0.45), |k| (k, PRIMARY)),
                None => (look.bindings.tap.label(), PRIMARY),
            };
            let hover = self.hit(field, action.map_or(Cmd::Tap, Cmd::Record));
            if recording {
                p.fill(field, RADIUS, BLUE.alpha(0.28));
                p.stroke(field.inflate(-0.75), RADIUS, LIGHT_BLUE, 1.5);
            } else {
                panel(p, field, BLACK.alpha(0.22), WHITE.alpha(if hover { 0.28 } else { 0.14 }));
            }
            centred(p, &keys, field.inflate(-4.0), 12.0, 600, opacity);

            if let Some(a) = action.filter(|&a| look.bindings.get(a).is_some()) {
                self.remove_button(Rect::new(r.x + r.w - 38.0, r.y + 10.0, 26.0, 26.0), Cmd::Unbind(a), 0.65);
            }
        }
        let y = row(Action::ALL.len() + 1).y;
        let reset = Rect::new(look.width - MARGIN - 132.0, y, 132.0, 30.0);
        self.button(reset, Cmd::Reset, "Restore defaults", Style::Secondary, true);
    }

    fn status_bar(&mut self, status: &str) {
        let (p, look) = (self.p, self.look);
        let bar = Rect::new(0.0, look.height - FOOTER, look.width, FOOTER);
        p.fill(bar, 0.0, BLACK.alpha(0.18));
        p.fill(Rect::new(0.0, bar.y, bar.w, 1.0), 0.0, WHITE.alpha(BORDER));
        // Keyboard hints, most useful first; those that don't fit are left out.
        let b = look.bindings;
        let hints = if look.settings {
            vec![(Some("Esc".into()), "Cancel or go back"), (Some("Backspace".into()), "Remove")]
        } else {
            let tap = (b.tap != TapKeys::Off).then(|| format!("Tap {}", b.tap.label()));
            vec![
                (b.label(Action::Capture), "Capture"),
                (b.label(Action::Wheel), "Wheel"),
                (tap.or_else(|| b.label(Action::Window)), "Window"),
            ]
        };
        let measure =
            |s: &str, weight| gfx::layout(s, font(10.5, weight), 300.0, 1, Align::Left).map_or(0.0, |t| t.width.ceil());
        const BETWEEN: f32 = 16.0;
        let mut room = bar.w - 220.0; // space kept for the status message
        let fitting: Vec<_> = hints
            .into_iter()
            .filter_map(|(key, action)| {
                let key = key?;
                let (key_w, action_w) = (measure(&key, 600) + 10.0, measure(action, 400));
                Some((key, action, key_w, action_w, key_w + action_w + 6.0 + BETWEEN))
            })
            .take_while(|hint| {
                room -= hint.4;
                room >= 0.0
            })
            .collect();
        let start = bar.w - fitting.iter().map(|hint| hint.4).sum::<f32>();
        let mut x = start;
        for (key, action, key_w, action_w, total) in fitting {
            let cap = Rect::new(x, bar.y + 7.0, key_w, 18.0);
            p.stroke(cap.inflate(-0.5), 3.0, WHITE.alpha(0.20), 1.0);
            centred(p, &key, cap, 10.5, 600, 0.82);
            text(p, action, Rect::new(x + key_w + 6.0, bar.y, action_w + 2.0, bar.h), 10.5, 400, SECONDARY);
            x += total;
        }
        let message = Rect::new(MARGIN, bar.y, (start - MARGIN - 12.0).max(40.0), bar.h);
        text(p, status, message, 11.5, 400, 0.82);
    }
}

/// Draws the window and returns its clickable areas; later entries lie on top.
pub fn draw(p: &Painter, store: &Store, look: &Look) -> Vec<(Rect, Cmd)> {
    // One neutral surface; with Mica behind, a little of the desktop colour comes through.
    let base = Color::rgb(0x1C1D20).alpha(if look.translucent { 0.78 } else { 1.0 });
    p.fill(Rect::new(0.0, 0.0, look.width, look.height), 0.0, base);
    let mut c = Canvas { p, look, hits: Vec::new() };
    if look.settings {
        c.editor();
    } else if store.clips.is_empty() {
        c.empty();
    } else {
        c.cards(store);
    }
    c.title_bar();
    c.command_bar(store);
    c.status_bar(&store.status);
    c.hits
}
