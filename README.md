# Zooompile

Select an area of the screen, OCR it, copy the text, and keep a clipboard history you can
cycle through. This is the Windows version, written in Rust. The original macOS app is in
`Sources/` (built with `build.sh`).

## Build and run

Needs Windows 10 or 11, Rust with the MSVC toolchain, and an OCR-capable Windows language
(Settings > Time & language > Language).

```powershell
.\build.ps1
```

This produces `dist\Zooompile.exe`, a single file with no extra runtime to install. Add
`-Install` to copy it to `%LOCALAPPDATA%\Programs\Zooompile` and create a Start menu entry.

It lives in the notification area; closing the window only hides it. The tray icon's
right-click menu has **Start with Windows** (off by default) and Quit.

## Look and feel

The history window is flat and dark with small corner radii and standard Windows caption
buttons; on Windows 11 22H2 or newer it uses the Mica material. The capture wheel and toasts
blur a snapshot of the screen behind them, taken when they appear.
`python assets/make_icon.py` regenerates the icon (needs Pillow).

## Shortcuts

These are the defaults. To change them, click **Shortcuts** in the history window (or
**Shortcuts…** in the tray menu), click a shortcut and press the new keys. Esc cancels,
Backspace removes. A shortcut needs Ctrl, Alt or Win, unless it is a function key. The tap
gesture can be Ctrl+Alt, Ctrl+Shift, Alt+Shift or Off. Settings are saved to
`%APPDATA%\Zooompile\shortcuts.json`.

| Keys | Action |
|---|---|
| Ctrl+Alt+S | Capture an area (Esc or right-click cancels) |
| Ctrl+Alt+V (hold) | Capture wheel: aim at a slice, release to paste |
| Ctrl+Alt+V (tap) | Leave the wheel open: click a slice, Esc or click outside closes |
| Ctrl+Alt+[ / ] | Older / newer clip |
| Ctrl+Alt (tap) or Ctrl+Alt+H | Show or hide the history window |

In the history window: click to copy, right-click or Delete to remove, Up/Down to move.

## Notes

- History (up to 200 clips) is stored unencrypted in `%APPDATA%\Zooompile\history.json`.
- Content that password managers mark as private is not recorded.
- Windows blocks pasting into apps running as administrator unless Zooompile is too.
- The default cycle shortcuts use the US-layout bracket keys; the app shows whatever your
  keyboard layout calls them.
- AltGr (right Alt) never triggers the tap gesture.

## Code layout

| Folder | Contents |
|---|---|
| `src/app/` | The controller: startup, hotkeys, and what happens to clips |
| `src/data/` | Clipboard history and shortcut settings, saved as JSON |
| `src/sys/` | Windows integration: clipboard, keyboard, OCR, tray |
| `src/ui/` | Drawing, effects, the history window, capture overlay, wheel and toasts |

## Testing

```powershell
cargo test
```

`ZOOOMPILE_DATA_DIR` overrides where history, settings and the log are stored.
`rustfmt.toml` holds the formatting rules (`cargo fmt`).
