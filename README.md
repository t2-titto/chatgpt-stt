# f10-dictation

A lightweight push-to-talk live dictation overlay for Linux (GNOME on Wayland with Xwayland). Tap **Caps Lock** (< 0.5 s) normally to toggle uppercase + LED; hold **Caps Lock** for more than 0.5 seconds to start dictating, and release **Caps Lock** to stop and paste.

## Features

- **Global Caps Lock hold-to-talk** via read-only `evdev` over `/dev/input/event*` (never grabs or consumes other keys; ignores auto-repeat and taps shorter than 0.5 s). Tapping Caps Lock works normally with its keyboard LED; holding > 0.5 s shows live subtitles and reverts Caps Lock back to its original state on release via the local `dictation-capslock@t2` GNOME Shell helper extension (using `Clutter` virtual keyboard — never `org.gnome.Mutter.RemoteDesktop`).
- **48 kHz mono PCM16LE capture** via `cpal` (2048-sample frames), with linear resampling if the microphone's native rate differs.
- **Live streaming WebSocket transcription** with partial segment revisions and final utterance assembly.
- **Non-focus-stealing multilingual YouTube-subtitle overlay** (`eframe`/`egui` X11 backend) positioned at the bottom center of the active monitor's usable workarea (`64%` width × `19%` height, `2.8%` font height), with smooth 60 FPS scrolling up to 3 lines (fading out the oldest top line cleanly without harsh jumps), connected RTL Arabic shaping (`bidi_arabic`), and Noto/CJK/Arabic fallback fonts.
- **Clean UTF-8 clipboard paste**: copies the exact model transcript (English, Chinese, Arabic, or any Unicode script, with exact model capitalization regardless of Caps Lock state) to the clipboard and pastes it into the focused window via `Ctrl+V` / `Ctrl+Shift+V` / `Shift+Insert` using X11 XTEST.

## Install

Install, update, and start `f10-dictation` with one command:

```bash
curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash
```

Re-running the same command checks for updates, pulls if newer commits are
available, rebuilds if source files changed, updates the GNOME helper extension
and autostart entry, and runs `--selftest`. Useful flags:

```bash
# Check status without modifying anything
curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash -s -- --check

# Uninstall
curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash -s -- --uninstall
```

## Requirements & Permissions

- **Graphical session**: Must run inside the graphical session with `DISPLAY` (and `XAUTHORITY` if needed) set.
- **Input group**: The user must be in the `input` group so `/dev/input/event*` devices are readable.
- **Credentials**: Reads `~/.codex/auth.json` (`tokens.access_token` and `tokens.account_id`) fresh on each dictation session (read-only).

## Build & Run

```bash
cargo build --release
```

Run normally:

```bash
WINIT_UNIX_BACKEND=x11 ./target/release/f10-dictation
```

To start it automatically at login, copy this to `~/.config/autostart/f10-dictation.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=F10 Dictation
Comment=Hold Caps Lock to dictate
Exec=env WINIT_UNIX_BACKEND=x11 /home/t2/Projects/f10-dictation/target/release/f10-dictation
Terminal=false
X-GNOME-Autostart-enabled=true
```

### CLI Flags

- `--selftest`: Verifies `~/.codex/auth.json` parsing, enumerates readable `KEY_CAPSLOCK` keyboards, checks the default microphone, and checks X11/XTEST connectivity without recording or connecting to the network.
- `--dry-run`: Displays the overlay with sample text for 3 seconds and exits.
- `--no-paste`: Clipboard-only mode (disables X11 XTEST paste shortcut).
- `--test-session <seconds>`: Runs a live microphone + STT + overlay session for `<seconds>` without waiting for Caps Lock, prints `FINAL: <text>`, and exits.

## Running Tests

```bash
cargo test
```

## How Overlay & Paste Work

- The overlay uses `eframe`/`egui` on X11 with decorations disabled, always-on-top enabled, mouse passthrough enabled, and `with_active(false)` so it never steals keyboard focus from the active application.
- Window dimensions, bottom margin, and font size are computed dynamically as percentages of the active monitor's usable workarea (`_NET_WORKAREA` intersected with XRandR monitor bounds) so captions stay crisp at bottom-center and never get clipped at the top or bottom on any resolution or DPI scale.
- When dictation finishes, the final UTF-8 transcript is always copied to the clipboard (`CLIPBOARD` + `PRIMARY`, with automatic `arboard` reconnect and `xclip` fallback). Next, `dictation-capslock@t2` injects the text directly into any focused Wayland text input (`Main.inputMethod.commit`) or triggers a Clutter virtual-keyboard paste chord (`Ctrl+V`, `Ctrl+Shift+V`, or `Shift+Insert`) for native Wayland windows, falling back to X11 XTEST when a real X11/Xwayland client window is focused. Because text is committed or pasted as UTF-8, exact model capitalization and all Unicode languages (English, Chinese, Arabic, etc.) are preserved regardless of Caps Lock state.

## Known Limitations

- **GNOME Shell extension load on first install**: GNOME Shell 51 on Wayland scans new extensions at session startup; log out and log back in once so `dictation-capslock@t2` loads for native Wayland text commit/paste and Caps Lock auto-revert. Until then, the transcript is always placed on the clipboard so you can paste with `Ctrl+V` anywhere, and X11/Xwayland windows still auto-paste via XTEST.
- **Clipboard lifetime**: the app keeps one long-lived clipboard owner while it runs, so the final transcript stays available. If the process exits immediately (e.g. `--test-session`), clipboard persistence depends on the desktop's clipboard manager.
- **Token refresh**: the app only reads `~/.codex/auth.json`. Let the desktop app or Codex CLI refresh it; do not run a second refresh loop (refresh tokens are single-use).
