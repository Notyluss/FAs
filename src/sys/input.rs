//! Global hotkeys, the modifier-tap gesture, and synthesized Ctrl+V.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

use crate::data::shortcuts::{Action, Bindings, Shortcut, TapKeys, ALT, CTRL, SHIFT, WIN};

/// Hotkey id of the temporary "Esc closes the ring" shortcut; actions use 1 upwards.
pub const HK_ESCAPE: i32 = 99;

/// Each modifier bit with the virtual keys that count as holding it.
const MODIFIERS: [(u32, &[VIRTUAL_KEY]); 4] =
    [(CTRL, &[VK_CONTROL]), (ALT, &[VK_MENU]), (SHIFT, &[VK_SHIFT]), (WIN, &[VK_LWIN, VK_RWIN])];

pub fn is_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

pub fn mouse_buttons_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(|k| is_down(k.0))
}

/// The modifier bits for which `down` reports any of their keys.
fn modifiers(down: impl Fn(u16) -> bool) -> u32 {
    MODIFIERS.iter().filter(|(_, keys)| keys.iter().any(|k| down(k.0))).fold(0, |all, m| all | m.0)
}

pub fn modifiers_held() -> bool {
    modifiers(is_down) != 0
}

/// The modifier bits held as of the message being processed.
pub fn message_modifiers() -> u32 {
    modifiers(|vk| unsafe { GetKeyState(vk as i32) } < 0)
}

/// True while every key of the shortcut is still physically held.
pub fn shortcut_held(s: Shortcut) -> bool {
    is_down(s.vk as u16) && modifiers(is_down) & s.mods == s.mods
}

pub fn action_of(hotkey_id: i32) -> Option<Action> {
    Action::ALL.into_iter().find(|&a| a as i32 + 1 == hotkey_id)
}

pub fn unregister_hotkeys(hwnd: HWND) {
    for action in Action::ALL {
        // Fails harmlessly for actions that weren't registered.
        let _ = unsafe { UnregisterHotKey(hwnd, action as i32 + 1) };
    }
}

/// Replaces all registrations and returns the actions whose keys another program already owns.
pub fn register_hotkeys(hwnd: HWND, bindings: &Bindings) -> Vec<Action> {
    unregister_hotkeys(hwnd);
    let refused = |&action: &Action| {
        bindings.get(action).is_some_and(|s| {
            let mods = HOT_KEY_MODIFIERS(s.mods) | MOD_NOREPEAT;
            unsafe { RegisterHotKey(hwnd, action as i32 + 1, mods, s.vk) }.is_err()
        })
    };
    Action::ALL.into_iter().filter(refused).collect()
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    if matches!(vk, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let ki = KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn send(inputs: &[INPUT]) -> bool {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

/// Sends Ctrl+V to the focused window. Returns false if Windows refused the input.
pub fn send_paste() -> bool {
    // Release anything still held so it doesn't mix into the shortcut.
    let stuck: Vec<INPUT> = [VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN]
        .into_iter()
        .filter(|k| is_down(k.0))
        .map(|k| key(k, true))
        .collect();
    if !stuck.is_empty() {
        send(&stuck);
    }
    send(&[key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)])
}

/// Brings one of our windows to the front. Windows only allows this for the process that
/// produced the latest input, so send an empty mouse movement first.
pub fn force_foreground(hwnd: HWND) {
    let mi = MOUSEINPUT { dwFlags: MOUSEEVENTF_MOVE, ..Default::default() };
    send(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }]);
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Asks for keyboard events (also while in the background) to be delivered as `WM_INPUT`.
/// Event-driven, so nothing runs while the keyboard is idle.
pub fn watch_keyboard(hwnd: HWND) -> bool {
    // Usage page 1, usage 6: generic keyboard.
    let device = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }.is_ok()
}

/// Decodes a `WM_INPUT` message into (virtual key, extended, pressed).
pub fn key_event(lparam: LPARAM) -> Option<(u16, bool, bool)> {
    let mut data = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let handle = HRAWINPUT(lparam.0 as _);
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let read = unsafe { GetRawInputData(handle, RID_INPUT, Some(&mut data as *mut _ as _), &mut size, header) };
    if read == u32::MAX || data.header.dwType != RIM_TYPEKEYBOARD.0 {
        return None;
    }
    let key = unsafe { data.data.keyboard };
    // Flag bit 0 = released, bit 1 = extended (the right-hand Ctrl and Alt).
    (key.VKey < 0xFF).then_some((key.VKey, key.Flags & 2 != 0, key.Flags & 1 == 0))
}

const TAP_LIMIT: Duration = Duration::from_millis(800);

/// "Tap Ctrl+Alt" (or another chosen pair): pressed together and released with no other key
/// or click in between. Right Alt never counts, because AltGr reports as Ctrl+Alt.
#[derive(Default)]
pub struct Tap {
    keys: TapKeys,
    /// One bit per physical key: left Ctrl, right Ctrl, left Alt, Shift.
    held: u8,
    armed: Option<Instant>,
    dirty: bool,
}

impl Tap {
    pub fn new(keys: TapKeys) -> Tap {
        Tap { keys, ..Tap::default() }
    }

    /// True while a tap is possible, so mouse buttons need watching.
    pub fn armed(&self) -> bool {
        self.armed.is_some() && !self.dirty
    }

    /// Something else used the keys (a shortcut or a click).
    pub fn cancel(&mut self) {
        self.dirty |= self.held != 0;
    }

    /// Feed one key event; returns true when a tap just completed.
    pub fn key(&mut self, vk: u16, extended: bool, pressed: bool, now: Instant) -> bool {
        let (bit, modifier) = match (vk, extended) {
            (0x11, false) | (0xA2, _) => (1, CTRL),
            (0x11, true) | (0xA3, _) => (2, CTRL),
            (0x12, false) | (0xA4, _) => (4, ALT),
            (0x10 | 0xA0 | 0xA1, _) => (8, SHIFT),
            _ => (0, 0),
        };
        if self.keys.mods() & modifier == 0 {
            if pressed {
                self.cancel();
            }
            false
        } else if pressed {
            self.held |= bit;
            let held = [(3, CTRL), (4, ALT), (8, SHIFT)]
                .into_iter()
                .filter(|(bits, _)| self.held & bits != 0)
                .fold(0, |all, (_, m)| all | m);
            if held == self.keys.mods() {
                self.armed.get_or_insert(now);
            }
            false
        } else {
            self.held &= !bit;
            if self.held != 0 {
                return false;
            }
            let fired = !self.dirty && self.armed.is_some_and(|t| now.duration_since(t) < TAP_LIMIT);
            *self = Tap::new(self.keys);
            fired
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: (u16, bool) = (0x11, false);
    const A: (u16, bool) = (0x12, false);
    const ALT_GR: (u16, bool) = (0x12, true);
    const S: (u16, bool) = (0x10, false);
    const LETTER: (u16, bool) = (0x53, false);

    /// Presses are positive steps, releases negative.
    fn fires(keys: TapKeys, steps: &[((u16, bool), bool)]) -> bool {
        let (mut tap, now) = (Tap::new(keys), Instant::now());
        steps.iter().fold(false, |fired, &((vk, ext), pressed)| tap.key(vk, ext, pressed, now) || fired)
    }

    #[test]
    fn the_chosen_pair_alone_fires() {
        let ctrl_alt = [(C, true), (A, true), (C, false), (A, false)];
        assert!(fires(TapKeys::CtrlAlt, &ctrl_alt));
        assert!(fires(TapKeys::CtrlAlt, &[(A, true), (C, true), (C, true), (A, false), (C, false)]));
        assert!(fires(TapKeys::CtrlShift, &[(C, true), (S, true), (S, false), (C, false)]));
        assert!(fires(TapKeys::AltShift, &[(S, true), (A, true), (A, false), (S, false)]));
        assert!(!fires(TapKeys::CtrlShift, &ctrl_alt));
        assert!(!fires(TapKeys::Off, &ctrl_alt));
    }

    #[test]
    fn other_keys_alt_gr_or_a_single_modifier_do_not_fire() {
        let no = |steps: &[_]| assert!(!fires(TapKeys::CtrlAlt, steps));
        no(&[(C, true), (A, true), (LETTER, true), (LETTER, false), (C, false), (A, false)]);
        no(&[(C, true), (ALT_GR, true), (ALT_GR, false), (C, false)]);
        no(&[(C, true), (C, false), (A, true), (A, false)]);
        no(&[(C, true), (S, true), (A, true), (A, false), (C, false)]);
    }

    #[test]
    fn holding_too_long_does_not_fire_and_state_resets() {
        let (mut tap, start) = (Tap::default(), Instant::now());
        tap.key(0x11, false, true, start);
        tap.key(0x12, false, true, start);
        tap.key(0x11, false, false, start);
        assert!(!tap.key(0x12, false, false, start + Duration::from_secs(2)));
        assert!(!tap.armed());
    }
}
