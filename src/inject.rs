use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use arboard::{LinuxClipboardKind, SetExtLinux};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _, Keycode, Keysym};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

const KEYSYM_SHIFT_L: Keysym = 0xffe1;
const KEYSYM_CONTROL_L: Keysym = 0xffe3;
const KEYSYM_INSERT: Keysym = 0xff63;

/// Verify X11 connectivity and XTEST extension availability for `--selftest`.
pub fn check_x11_connection() -> Result<String> {
    let (conn, screen_num) =
        x11rb::connect(None).context("failed to connect to X11 display (is DISPLAY set?)")?;
    let ver = conn
        .xtest_get_version(2, 2)
        .context("XTEST query failed")?
        .reply()
        .context("XTEST reply failed")?;
    Ok(format!(
        "X11 connected (screen {}, XTEST {}.{})",
        screen_num, ver.major_version, ver.minor_version
    ))
}

/// Long-lived clipboard owner. X11 selections die with the owning connection,
/// so keep one Clipboard alive for the life of the daemon.
fn clipboard() -> &'static Mutex<Option<arboard::Clipboard>> {
    static CLIPBOARD: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
    CLIPBOARD.get_or_init(|| Mutex::new(arboard::Clipboard::new().ok()))
}

fn set_selection_xclip(kind: LinuxClipboardKind, text: &str) -> Result<()> {
    let sel_name = match kind {
        LinuxClipboardKind::Clipboard => "clipboard",
        LinuxClipboardKind::Primary => "primary",
        LinuxClipboardKind::Secondary => "secondary",
    };
    let mut child = Command::new("xclip")
        .args(["-selection", sel_name, "-i"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to spawn xclip fallback")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .context("failed to write text to xclip")?;
    }
    let status = child.wait().context("failed to wait for xclip")?;
    if !status.success() {
        anyhow::bail!("xclip exited with status {status}");
    }
    Ok(())
}

fn set_selection_with_retry(kind: LinuxClipboardKind, text: &str) -> Result<()> {
    let mut guard = clipboard()
        .lock()
        .map_err(|_| anyhow::anyhow!("clipboard lock poisoned"))?;

    for attempt in 0..2 {
        if guard.is_none() {
            match arboard::Clipboard::new() {
                Ok(cb) => *guard = Some(cb),
                Err(e) => {
                    if attempt == 1 {
                        drop(guard);
                        return set_selection_xclip(kind, text)
                            .with_context(|| format!("arboard open failed ({e})"));
                    }
                    continue;
                }
            }
        }
        let res = guard
            .as_mut()
            .expect("clipboard initialized above")
            .set()
            .clipboard(kind)
            .text(text.to_string());
        if res.is_ok() {
            return Ok(());
        }
        // Reset potentially stale X11 clipboard connection and retry once.
        *guard = None;
        if attempt == 1 {
            let err = res.unwrap_err();
            drop(guard);
            return set_selection_xclip(kind, text)
                .with_context(|| format!("arboard set failed ({err})"));
        }
    }
    unreachable!()
}

/// Copy text to the system CLIPBOARD selection via `arboard` (with reconnect and `xclip` fallback).
pub fn copy_to_clipboard(text: &str) -> Result<()> {
    set_selection_with_retry(LinuxClipboardKind::Clipboard, text)
}

/// Copy text to the X11 PRIMARY selection via `arboard` (used for Shift+Insert terminals).
pub fn copy_to_primary(text: &str) -> Result<()> {
    set_selection_with_retry(LinuxClipboardKind::Primary, text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteChord {
    CtrlV,
    CtrlShiftV,
    ShiftInsert,
}

/// Choose the appropriate paste shortcut based on lowercase `WM_CLASS` strings.
pub fn choose_paste_chord(wm_classes: &[String]) -> PasteChord {
    const LEGACY_TERMINALS: &[&str] = &[
        "xterm",
        "uxterm",
        "urxvt",
        "rxvt",
        "rxvt-unicode",
        "st",
        "st-256color",
    ];
    const MODERN_TERMINALS: &[&str] = &[
        "gnome-terminal",
        "gnome-terminal-server",
        "kgx",
        "org.gnome.console",
        "ptyxis",
        "org.gnome.ptyxis",
        "kitty",
        "alacritty",
        "konsole",
        "wezterm",
        "org.wezfurlong.wezterm",
        "xfce4-terminal",
        "tilix",
        "terminator",
        "mate-terminal",
        "lxterminal",
        "foot",
        "ghostty",
        "com.mitchellh.ghostty",
        "rio",
        "sakura",
        "guake",
        "tilda",
        "qterminal",
        "hyper",
        "tabby",
        "warp",
    ];

    for cls in wm_classes {
        let lower = cls.trim().to_ascii_lowercase();
        if LEGACY_TERMINALS.iter().any(|&t| t == lower) {
            return PasteChord::ShiftInsert;
        }
        if MODERN_TERMINALS.iter().any(|&t| t == lower) {
            return PasteChord::CtrlShiftV;
        }
    }
    PasteChord::CtrlV
}

/// Encode a UTF-8 string as a `GLib.Variant` string literal compatible with `gdbus call`.
pub fn encode_gvariant_string(text: &str) -> Result<String> {
    serde_json::to_string(text).context("failed to encode string for gdbus")
}

/// Ask the local GNOME Shell extension `dictation-capslock@t2` (if loaded) to commit
/// `text` directly into a focused Wayland text input or send a virtual keyboard paste chord.
pub async fn type_text_via_extension(text: &str) -> bool {
    let Ok(encoded) = encode_gvariant_string(text) else {
        return false;
    };
    let fut = tokio::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.t2.DictationCapsLock",
            "--object-path",
            "/org/t2/DictationCapsLock",
            "--method",
            "org.t2.DictationCapsLock.TypeText",
            &encoded,
        ])
        .output();
    match tokio::time::timeout(std::time::Duration::from_millis(500), fut).await {
        Ok(Ok(out)) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim().contains("true")
        }
        _ => false,
    }
}

/// X11 XTEST shortcut injector for pasting UTF-8 clipboard contents into X11/Xwayland windows.
pub struct X11Injector {
    conn: RustConnection,
    root_window: xproto::Window,
    ctrl_keycode: Keycode,
    shift_keycode: Keycode,
    v_keycode: Keycode,
    insert_keycode: Keycode,
}

impl X11Injector {
    pub fn connect() -> Result<Self> {
        let (conn, screen_num) =
            x11rb::connect(None).context("failed to connect to X11 display for pasting")?;
        let root_window = conn
            .setup()
            .roots
            .get(screen_num)
            .context("missing X11 root screen")?
            .root;
        conn.xtest_get_version(2, 2)
            .context("XTEST not available")?
            .reply()
            .context("XTEST version reply failed")?;

        let setup = conn.setup();
        let min_keycode = setup.min_keycode;
        let max_keycode = setup.max_keycode;
        let count = max_keycode - min_keycode + 1;

        let mapping = conn
            .get_keyboard_mapping(min_keycode, count)
            .context("get_keyboard_mapping failed")?
            .reply()
            .context("get_keyboard_mapping reply failed")?;

        let keysyms_per_keycode = mapping.keysyms_per_keycode;
        let keysyms = mapping.keysyms;

        let ctrl_keycode =
            find_keycode_exact(&keysyms, min_keycode, keysyms_per_keycode, KEYSYM_CONTROL_L)
                .map(|(kc, _)| kc)
                .unwrap_or(37);
        let shift_keycode =
            find_keycode_exact(&keysyms, min_keycode, keysyms_per_keycode, KEYSYM_SHIFT_L)
                .map(|(kc, _)| kc)
                .unwrap_or(50);
        let v_keycode =
            find_keycode_exact(&keysyms, min_keycode, keysyms_per_keycode, b'v' as Keysym)
                .map(|(kc, _)| kc)
                .unwrap_or(55);
        let insert_keycode =
            find_keycode_exact(&keysyms, min_keycode, keysyms_per_keycode, KEYSYM_INSERT)
                .map(|(kc, _)| kc)
                .unwrap_or(118);

        Ok(Self {
            conn,
            root_window,
            ctrl_keycode,
            shift_keycode,
            v_keycode,
            insert_keycode,
        })
    }

    /// Returns true if `target_xid` currently has X11 input focus.
    pub fn is_window_focused(&self, target_xid: Option<u32>) -> bool {
        let Some(txid) = target_xid else {
            return false;
        };
        let Ok(cookie) = self.conn.get_input_focus() else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        reply.focus == txid
    }

    /// Returns true if an external window (not `overlay_xid`) currently has X11 input focus.
    pub fn has_external_focus(&self, overlay_xid: Option<u32>) -> bool {
        let Ok(cookie) = self.conn.get_input_focus() else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        let focus = reply.focus;
        if focus == 0 || focus == 1 {
            return false;
        }
        if let Some(ox) = overlay_xid {
            if focus == ox {
                return false;
            }
        }
        true
    }

    /// Returns true only when an actual X11/Xwayland client window (not Mutter's 1x1 guard
    /// window or our own overlay) has X11 focus.
    pub fn has_real_x11_window_focus(&self, overlay_xid: Option<u32>) -> bool {
        if !self.has_external_focus(overlay_xid) {
            return false;
        }
        let classes = self.focused_wm_classes(overlay_xid);
        classes
            .iter()
            .any(|c| !c.is_empty() && c != "f10-dictation" && c != "mutter-x11-frames")
    }

    /// Inspect the active/focused X11 window's `WM_CLASS` and return the matching paste chord.
    pub fn paste_chord_for_focused(&self, overlay_xid: Option<u32>) -> PasteChord {
        let classes = self.focused_wm_classes(overlay_xid);
        if classes.is_empty() {
            PasteChord::CtrlV
        } else {
            choose_paste_chord(&classes)
        }
    }

    fn focused_wm_classes(&self, overlay_xid: Option<u32>) -> Vec<String> {
        if let Some(active) = self.active_window() {
            if Some(active) != overlay_xid {
                let classes = self.read_wm_class(active);
                if !classes.is_empty() {
                    return classes;
                }
            }
        }

        let Ok(cookie) = self.conn.get_input_focus() else {
            return Vec::new();
        };
        let Ok(reply) = cookie.reply() else {
            return Vec::new();
        };
        let mut win = reply.focus;
        if win == 0 || win == 1 || Some(win) == overlay_xid {
            return Vec::new();
        }

        for _ in 0..16 {
            let classes = self.read_wm_class(win);
            if !classes.is_empty() {
                return classes;
            }
            let Ok(tree_cookie) = self.conn.query_tree(win) else {
                break;
            };
            let Ok(tree) = tree_cookie.reply() else {
                break;
            };
            if tree.parent == 0 || tree.parent == self.root_window {
                break;
            }
            win = tree.parent;
        }

        Vec::new()
    }

    /// Send the paste shortcut chord via X11 XTEST.
    pub fn send_paste_chord(&self, chord: PasteChord) -> Result<()> {
        match chord {
            PasteChord::CtrlV => {
                self.fake_key(self.ctrl_keycode, true)?;
                self.fake_key(self.v_keycode, true)?;
                self.fake_key(self.v_keycode, false)?;
                self.fake_key(self.ctrl_keycode, false)?;
            }
            PasteChord::CtrlShiftV => {
                self.fake_key(self.ctrl_keycode, true)?;
                self.fake_key(self.shift_keycode, true)?;
                self.fake_key(self.v_keycode, true)?;
                self.fake_key(self.v_keycode, false)?;
                self.fake_key(self.shift_keycode, false)?;
                self.fake_key(self.ctrl_keycode, false)?;
            }
            PasteChord::ShiftInsert => {
                self.fake_key(self.shift_keycode, true)?;
                self.fake_key(self.insert_keycode, true)?;
                self.fake_key(self.insert_keycode, false)?;
                self.fake_key(self.shift_keycode, false)?;
            }
        }
        self.conn.flush().context("X11 flush failed")?;
        Ok(())
    }

    fn active_window(&self) -> Option<xproto::Window> {
        let atom = self
            .conn
            .intern_atom(true, b"_NET_ACTIVE_WINDOW")
            .ok()?
            .reply()
            .ok()?
            .atom;
        if atom == 0 {
            return None;
        }
        let reply = self
            .conn
            .get_property(false, self.root_window, atom, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let win = reply.value32()?.next()?;
        if win == 0 {
            None
        } else {
            Some(win)
        }
    }

    fn read_wm_class(&self, win: xproto::Window) -> Vec<String> {
        let Ok(cookie) =
            self.conn
                .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
        else {
            return Vec::new();
        };
        let Ok(reply) = cookie.reply() else {
            return Vec::new();
        };
        reply
            .value
            .split(|&b| b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).to_ascii_lowercase())
            .collect()
    }

    fn fake_key(&self, keycode: Keycode, press: bool) -> Result<()> {
        let event_type = if press {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        self.conn
            .xtest_fake_input(event_type, keycode, x11rb::CURRENT_TIME, x11rb::NONE, 0, 0, 0)
            .context("xtest_fake_input failed")?;
        Ok(())
    }
}

/// Ask the local GNOME Shell extension `dictation-capslock@t2` (if loaded) to toggle
/// Caps Lock back to its pre-hold state via Clutter virtual keyboard (never RemoteDesktop).
pub async fn toggle_capslock_via_extension() {
    let fut = tokio::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.t2.DictationCapsLock",
            "--object-path",
            "/org/t2/DictationCapsLock",
            "--method",
            "org.t2.DictationCapsLock.ToggleCapsLock",
        ])
        .output();
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), fut).await;
}

fn find_keycode_exact(
    keysyms: &[Keysym],
    min_keycode: Keycode,
    per_kc: u8,
    target: Keysym,
) -> Option<(Keycode, bool)> {
    let stride = per_kc as usize;
    if stride == 0 {
        return None;
    }
    for (idx, chunk) in keysyms.chunks_exact(stride).enumerate() {
        let kc = min_keycode as usize + idx;
        if kc > u8::MAX as usize {
            break;
        }
        if chunk.get(0).copied() == Some(target) {
            return Some((kc as Keycode, false));
        }
        if chunk.get(1).copied() == Some(target) {
            return Some((kc as Keycode, true));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_paste_chord_matches_browsers_modern_and_legacy_terminals() {
        assert_eq!(
            choose_paste_chord(&["google-chrome".into(), "Google-chrome".into()]),
            PasteChord::CtrlV
        );
        assert_eq!(
            choose_paste_chord(&["code".into(), "Code".into()]),
            PasteChord::CtrlV
        );
        assert_eq!(
            choose_paste_chord(&["gnome-terminal-server".into(), "Gnome-terminal".into()]),
            PasteChord::CtrlShiftV
        );
        assert_eq!(
            choose_paste_chord(&["kitty".into()]),
            PasteChord::CtrlShiftV
        );
        assert_eq!(
            choose_paste_chord(&["Alacritty".into()]),
            PasteChord::CtrlShiftV
        );
        assert_eq!(
            choose_paste_chord(&["xterm".into(), "XTerm".into()]),
            PasteChord::ShiftInsert
        );
        assert_eq!(
            choose_paste_chord(&["URxvt".into()]),
            PasteChord::ShiftInsert
        );
        assert_eq!(choose_paste_chord(&[]), PasteChord::CtrlV);
    }

    #[test]
    fn encode_gvariant_string_preserves_quotes_escapes_and_unicode() {
        let raw = "-flag \"quoted\" \\ line1\nمرحبا بالعالم 你好世界 🌍";
        let encoded = encode_gvariant_string(raw).unwrap();
        assert!(encoded.starts_with('"') && encoded.ends_with('"'));
        let decoded: String = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, raw);
    }
}
