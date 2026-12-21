use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use evdev::{Device, EventType, Key};
use tokio::sync::{mpsc, watch};

/// Default global push-to-talk key (`KEY_CAPSLOCK`).
pub const HOTKEY: Key = Key::KEY_CAPSLOCK;

/// Minimum duration the hotkey must be held before a dictation session starts.
pub const HOLD_THRESHOLD: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Started,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldState {
    Idle,
    PressedPending { pressed_at: Instant },
    Active,
}

/// Pure state machine for the hold-to-talk gesture.
///
/// - Pressing the hotkey enters `PressedPending`.
/// - Auto-repeat events (`value == 2`) are ignored.
/// - If released before `HOLD_THRESHOLD`, nothing is emitted.
/// - Once `HOLD_THRESHOLD` elapses while held, `HotkeyEvent::Started` is emitted.
/// - Releasing while `Active` emits `HotkeyEvent::Stopped`.
#[derive(Debug)]
pub struct HoldStateMachine {
    state: HoldState,
    threshold: Duration,
}

impl Default for HoldStateMachine {
    fn default() -> Self {
        Self::new(HOLD_THRESHOLD)
    }
}

impl HoldStateMachine {
    pub fn new(threshold: Duration) -> Self {
        Self {
            state: HoldState::Idle,
            threshold,
        }
    }

    pub fn is_pending(&self) -> bool {
        matches!(self.state, HoldState::PressedPending { .. })
    }

    pub fn on_press(&mut self, now: Instant) {
        if self.state == HoldState::Idle {
            self.state = HoldState::PressedPending { pressed_at: now };
        }
    }

    pub fn on_repeat(&mut self) {
        // Intentionally ignored.
    }

    pub fn tick(&mut self, now: Instant) -> Option<HotkeyEvent> {
        if let HoldState::PressedPending { pressed_at } = self.state {
            if now.saturating_duration_since(pressed_at) >= self.threshold {
                self.state = HoldState::Active;
                return Some(HotkeyEvent::Started);
            }
        }
        None
    }

    pub fn on_release(&mut self, now: Instant) -> Vec<HotkeyEvent> {
        match self.state {
            HoldState::Idle => Vec::new(),
            HoldState::PressedPending { pressed_at } => {
                self.state = HoldState::Idle;
                if now.saturating_duration_since(pressed_at) >= self.threshold {
                    vec![HotkeyEvent::Started, HotkeyEvent::Stopped]
                } else {
                    Vec::new()
                }
            }
            HoldState::Active => {
                self.state = HoldState::Idle;
                vec![HotkeyEvent::Stopped]
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct KeyboardInfo {
    pub path: PathBuf,
    pub name: String,
}

/// Enumerate readable `/dev/input/event*` devices that report `KEY_CAPSLOCK`.
/// Never grabs or modifies devices.
pub fn enumerate_keyboards() -> Result<Vec<KeyboardInfo>> {
    let mut paths: Vec<PathBuf> = fs::read_dir("/dev/input")
        .context("failed to read /dev/input")?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .map_or(false, |n| n.starts_with("event"))
        })
        .collect();
    paths.sort();

    let mut keyboards = Vec::new();
    for path in paths {
        if let Ok(device) = Device::open(&path) {
            let has_hotkey = device
                .supported_keys()
                .map_or(false, |keys| keys.contains(HOTKEY));
            if has_hotkey {
                let name = device.name().unwrap_or("unknown").to_string();
                keyboards.push(KeyboardInfo { path, name });
            }
        }
    }
    Ok(keyboards)
}

/// Listen on all readable Caps-Lock-capable `/dev/input/event*` devices without grabbing.
/// Discards all events except `KEY_CAPSLOCK` press/release.
pub async fn run_hotkey_listener(
    tx: mpsc::UnboundedSender<HotkeyEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let keyboards = enumerate_keyboards()?;
    if keyboards.is_empty() {
        anyhow::bail!(
            "no readable keyboard devices with KEY_CAPSLOCK found in /dev/input/event* (is user in 'input' group?)"
        );
    }

    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<i32>();
    let mut reader_handles = Vec::new();

    for kb in keyboards {
        let device = match Device::open(&kb.path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let mut stream = match device.into_event_stream() {
            Ok(s) => s,
            Err(_) => continue,
        };
        let raw_tx_clone = raw_tx.clone();
        let mut reader_shutdown = shutdown.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = reader_shutdown.changed() => {
                        if *reader_shutdown.borrow() {
                            break;
                        }
                    }
                    res = stream.next_event() => {
                        match res {
                            Ok(ev) => {
                                // Only inspect HOTKEY (KEY_CAPSLOCK); discard everything else immediately.
                                if ev.event_type() == EventType::KEY && ev.code() == HOTKEY.code() {
                                    let _ = raw_tx_clone.send(ev.value());
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });
        reader_handles.push(handle);
    }
    drop(raw_tx);

    let mut sm = HoldStateMachine::default();
    let mut tick_interval = tokio::time::interval(Duration::from_millis(20));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            maybe_val = raw_rx.recv() => {
                match maybe_val {
                    Some(1) => sm.on_press(Instant::now()),
                    Some(0) => {
                        for ev in sm.on_release(Instant::now()) {
                            let _ = tx.send(ev);
                        }
                    }
                    Some(2) => sm.on_repeat(),
                    Some(_) => {}
                    None => break,
                }
            }
            _ = tick_interval.tick(), if sm.is_pending() => {
                if let Some(ev) = sm.tick(Instant::now()) {
                    let _ = tx.send(ev);
                }
            }
        }
    }

    for handle in reader_handles {
        handle.abort();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_shorter_than_threshold_does_nothing() {
        let mut sm = HoldStateMachine::new(Duration::from_millis(500));
        let t0 = Instant::now();
        sm.on_press(t0);
        assert!(sm.is_pending());
        assert_eq!(sm.tick(t0 + Duration::from_millis(200)), None);
        assert!(sm.on_release(t0 + Duration::from_millis(350)).is_empty());
        assert!(!sm.is_pending());
    }

    #[test]
    fn hold_longer_than_threshold_starts_and_release_stops() {
        let mut sm = HoldStateMachine::new(Duration::from_millis(500));
        let t0 = Instant::now();
        sm.on_press(t0);
        assert_eq!(sm.tick(t0 + Duration::from_millis(499)), None);
        assert_eq!(
            sm.tick(t0 + Duration::from_millis(500)),
            Some(HotkeyEvent::Started)
        );
        assert!(!sm.is_pending());
        assert_eq!(
            sm.on_release(t0 + Duration::from_millis(1200)),
            vec![HotkeyEvent::Stopped]
        );
    }

    #[test]
    fn autorepeat_is_ignored() {
        let mut sm = HoldStateMachine::new(Duration::from_millis(500));
        let t0 = Instant::now();
        sm.on_press(t0);
        sm.on_repeat();
        sm.on_repeat();
        assert_eq!(sm.tick(t0 + Duration::from_millis(300)), None);
        sm.on_repeat();
        assert_eq!(
            sm.tick(t0 + Duration::from_millis(510)),
            Some(HotkeyEvent::Started)
        );
        sm.on_repeat();
        assert_eq!(
            sm.on_release(t0 + Duration::from_millis(900)),
            vec![HotkeyEvent::Stopped]
        );
    }

    #[test]
    fn release_while_idle_does_nothing() {
        let mut sm = HoldStateMachine::default();
        let t0 = Instant::now();
        assert!(sm.on_release(t0).is_empty());
    }

    #[test]
    fn release_at_or_after_threshold_before_tick_starts_then_stops() {
        let mut sm = HoldStateMachine::new(Duration::from_millis(500));
        let t0 = Instant::now();
        sm.on_press(t0);
        assert_eq!(
            sm.on_release(t0 + Duration::from_millis(500)),
            vec![HotkeyEvent::Started, HotkeyEvent::Stopped]
        );
        assert!(!sm.is_pending());

        sm.on_press(t0 + Duration::from_secs(1));
        assert_eq!(
            sm.on_release(t0 + Duration::from_secs(1) + Duration::from_millis(505)),
            vec![HotkeyEvent::Started, HotkeyEvent::Stopped]
        );
    }

    #[test]
    fn hotkey_is_caps_lock() {
        assert_eq!(HOTKEY, Key::KEY_CAPSLOCK);
    }
}
