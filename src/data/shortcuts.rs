//! The user's keyboard shortcuts: what they are, how they're shown, and where they're saved.

use std::cell::Cell;

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_CHAR};

use crate::sys::win;

// The same bits `RegisterHotKey` uses.
pub const ALT: u32 = 1;
pub const CTRL: u32 = 2;
pub const SHIFT: u32 = 4;
pub const WIN: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shortcut {
    pub mods: u32,
    /// Windows virtual-key code.
    pub vk: u32,
}

/// "Ctrl+Alt" for the matching bits.
pub fn modifier_label(mods: u32) -> String {
    let names = [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift"), (WIN, "Win")];
    names.iter().filter(|(bit, _)| mods & bit != 0).map(|n| n.1).collect::<Vec<_>>().join("+")
}

pub fn is_modifier_key(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn key_name(vk: u32) -> String {
    const NAMED: [(u32, &str); 18] = [
        (0x08, "Backspace"),
        (0x09, "Tab"),
        (0x0D, "Enter"),
        (0x13, "Pause"),
        (0x1B, "Esc"),
        (0x20, "Space"),
        (0x21, "Page Up"),
        (0x22, "Page Down"),
        (0x23, "End"),
        (0x24, "Home"),
        (0x25, "Left"),
        (0x26, "Up"),
        (0x27, "Right"),
        (0x28, "Down"),
        (0x2C, "Print Screen"),
        (0x2D, "Insert"),
        (0x2E, "Delete"),
        (0x91, "Scroll Lock"),
    ];
    if let Some((_, name)) = NAMED.iter().find(|n| n.0 == vk) {
        return name.to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => {
            // Punctuation depends on the keyboard layout, so ask Windows.
            let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0xFFFF;
            match char::from_u32(c).filter(|c| !c.is_control() && !c.is_whitespace()) {
                Some(c) => c.to_uppercase().to_string(),
                None => format!("Key {vk}"),
            }
        }
    }
}

impl Shortcut {
    /// E.g. "Ctrl+Alt+S".
    pub fn label(&self) -> String {
        let mods = modifier_label(self.mods);
        let plus = if mods.is_empty() { "" } else { "+" };
        format!("{mods}{plus}{}", key_name(self.vk))
    }

    /// Why this combination can't be a global shortcut, if it can't.
    pub fn problem(&self) -> Option<&'static str> {
        // Function keys and a few system keys are safe on their own.
        let standalone = matches!(self.vk, 0x70..=0x87 | 0x13 | 0x2C | 0x91);
        if self.vk == 0 || self.vk > 0xFE || is_modifier_key(self.vk) {
            Some("Press a key together with the modifiers")
        } else if self.mods & (CTRL | ALT | WIN) == 0 && !standalone {
            Some("Include Ctrl, Alt or Win (or use an F key)")
        } else if self.mods == CTRL && matches!(self.vk, 0x43 | 0x56 | 0x58) {
            Some("That is needed for copy and paste")
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Capture,
    Wheel,
    Older,
    Newer,
    Window,
}

impl Action {
    pub const ALL: [Action; 5] = [Action::Capture, Action::Wheel, Action::Older, Action::Newer, Action::Window];

    pub fn name(self) -> &'static str {
        ["Capture area", "Capture wheel", "Older clip", "Newer clip", "Show or hide window"][self as usize]
    }

    pub fn description(self) -> &'static str {
        [
            "Drag over text on screen to copy it",
            "Hold and release to paste, or tap to keep open",
            "Step back through your history",
            "Step forward through your history",
            "Open this window from anywhere",
        ][self as usize]
    }
}

/// The modifier pair that opens the window when pressed and released on its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum TapKeys {
    #[default]
    CtrlAlt,
    CtrlShift,
    AltShift,
    Off,
}

impl TapKeys {
    pub fn mods(self) -> u32 {
        [CTRL | ALT, CTRL | SHIFT, ALT | SHIFT, 0][self as usize]
    }

    pub fn label(self) -> String {
        if self == TapKeys::Off {
            "Off".into()
        } else {
            modifier_label(self.mods())
        }
    }

    pub fn next(self) -> TapKeys {
        [TapKeys::CtrlShift, TapKeys::AltShift, TapKeys::Off, TapKeys::CtrlAlt][self as usize]
    }
}

/// `None` means the action has no shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bindings {
    capture: Option<Shortcut>,
    wheel: Option<Shortcut>,
    older: Option<Shortcut>,
    newer: Option<Shortcut>,
    window: Option<Shortcut>,
    pub tap: TapKeys,
}

impl Default for Bindings {
    fn default() -> Self {
        let key = |vk| Some(Shortcut { mods: CTRL | ALT, vk });
        // S, V, [, ] and H.
        let (capture, wheel, older, newer, window) = (key(0x53), key(0x56), key(0xDB), key(0xDD), key(0x48));
        Bindings { capture, wheel, older, newer, window, tap: TapKeys::CtrlAlt }
    }
}

impl Bindings {
    pub fn slot(&mut self, action: Action) -> &mut Option<Shortcut> {
        match action {
            Action::Capture => &mut self.capture,
            Action::Wheel => &mut self.wheel,
            Action::Older => &mut self.older,
            Action::Newer => &mut self.newer,
            Action::Window => &mut self.window,
        }
    }

    pub fn get(mut self, action: Action) -> Option<Shortcut> {
        *self.slot(action)
    }

    pub fn label(self, action: Action) -> Option<String> {
        self.get(action).map(|s| s.label())
    }

    /// The other action already using this combination.
    pub fn conflict(self, action: Action, shortcut: Shortcut) -> Option<Action> {
        Action::ALL.into_iter().find(|&a| a != action && self.get(a) == Some(shortcut))
    }

    /// Drops anything unusable or duplicated from a hand-edited file.
    fn sanitized(mut self) -> Bindings {
        for action in Action::ALL {
            if self.get(action).is_some_and(|s| s.problem().is_some() || self.conflict(action, s).is_some()) {
                *self.slot(action) = None;
            }
        }
        self
    }
}

thread_local! {
    static CURRENT: Cell<Bindings> = Cell::default();
}

pub fn load() {
    if let Some(saved) = win::data_file("shortcuts.json").and_then(|p| super::load_json::<Bindings>(&p)) {
        CURRENT.set(saved.sanitized());
    }
}

pub fn current() -> Bindings {
    CURRENT.get()
}

pub fn save(bindings: Bindings) {
    CURRENT.set(bindings);
    if !win::data_file("shortcuts.json").is_some_and(|p| super::save_json(&p, &bindings)) {
        win::log("could not save the shortcuts");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_naturally() {
        assert_eq!(Bindings::default().label(Action::Capture).unwrap(), "Ctrl+Alt+S");
        assert_eq!(Shortcut { mods: SHIFT | WIN, vk: 0x78 }.label(), "Shift+Win+F9");
        assert_eq!(Shortcut { mods: 0, vk: 0x20 }.label(), "Space");
        assert_eq!(TapKeys::AltShift.label(), "Alt+Shift");
        assert_eq!(TapKeys::Off.next(), TapKeys::CtrlAlt);
    }

    #[test]
    fn unsafe_combinations_are_refused() {
        let ok = |mods, vk| Shortcut { mods, vk }.problem().is_none();
        assert!(ok(CTRL | SHIFT, 0x41) && ok(0, 0x78));
        assert!(!ok(0, 0x41) && !ok(SHIFT, 0x41) && !ok(CTRL, 0x56) && !ok(CTRL, 0x11));
    }

    #[test]
    fn saved_files_may_be_partial_and_are_sanitised() {
        let parse = |json: &str| serde_json::from_str::<Bindings>(json).unwrap().sanitized();
        let b = parse(r#"{"capture":{"mods":6,"vk":65},"older":null}"#);
        assert_eq!(b.get(Action::Capture), Some(Shortcut { mods: CTRL | SHIFT, vk: 65 }));
        assert_eq!((b.older, b.wheel), (None, Bindings::default().wheel));
        // A duplicate and a bare letter are both dropped.
        let b = parse(r#"{"capture":{"mods":3,"vk":86},"newer":{"mods":0,"vk":65}}"#);
        assert!(b.capture.is_none() || b.wheel.is_none());
        assert_eq!(b.newer, None);
        let round = serde_json::to_string(&Bindings::default()).unwrap();
        assert_eq!(parse(&round), Bindings::default());
    }
}
