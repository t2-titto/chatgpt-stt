mod audio;
mod bidi_arabic;
mod hotkey;
mod inject;
mod overlay;
mod stt;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::audio::AudioCapture;
use crate::hotkey::HotkeyEvent;
use crate::inject::X11Injector;
use crate::overlay::OverlayController;
use crate::stt::SttEvent;

#[derive(Debug, Clone, Copy)]
struct CliArgs {
    selftest: bool,
    dry_run: bool,
    no_paste: bool,
    test_session_secs: Option<f64>,
    help: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = CliArgs {
        selftest: false,
        dry_run: false,
        no_paste: false,
        test_session_secs: None,
        help: false,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--selftest" => args.selftest = true,
            "--dry-run" => args.dry_run = true,
            "--no-paste" => args.no_paste = true,
            "--test-session" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--test-session requires <seconds>".to_string())?;
                let secs: f64 = val
                    .parse()
                    .map_err(|_| format!("invalid --test-session duration: {val}"))?;
                if !secs.is_finite() || secs <= 0.0 {
                    return Err("--test-session duration must be > 0".to_string());
                }
                args.test_session_secs = Some(secs);
            }
            s if s.starts_with("--test-session=") => {
                let val = &s["--test-session=".len()..];
                let secs: f64 = val
                    .parse()
                    .map_err(|_| format!("invalid --test-session duration: {val}"))?;
                if !secs.is_finite() || secs <= 0.0 {
                    return Err("--test-session duration must be > 0".to_string());
                }
                args.test_session_secs = Some(secs);
            }
            "-h" | "--help" => args.help = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn print_help() {
    println!(
        "f10-dictation - Push-to-talk live dictation overlay (Tap Caps Lock normally; hold > 0.5 s to dictate)\n\n\
         USAGE:\n\
         \tf10-dictation [OPTIONS]\n\n\
         OPTIONS:\n\
         \t--selftest                Verify auth, keyboards, microphone, and X11 connectivity\n\
         \t--dry-run                 Show the overlay with sample text for 3 seconds and exit\n\
         \t--no-paste                Clipboard-only mode (disable X11 XTEST live typing)\n\
         \t--test-session <seconds>  Run a live mic + STT session for N seconds without hotkey, print FINAL: <text>, and exit\n\
         \t-h, --help                Show this help message"
    );
}

fn run_selftest() -> ExitCode {
    let mut all_ok = true;

    match stt::load_auth_credentials() {
        Ok(creds) => {
            println!(
                "[OK]   Auth: ~/.codex/auth.json valid (account_id: {})",
                creds.account_id
            );
        }
        Err(e) => {
            println!("[FAIL] Auth: {e}");
            all_ok = false;
        }
    }

    match hotkey::enumerate_keyboards() {
        Ok(kbs) if !kbs.is_empty() => {
            let names: Vec<String> = kbs
                .iter()
                .map(|k| format!("{} ({})", k.path.display(), k.name))
                .collect();
            println!(
                "[OK]   Keyboards with KEY_CAPSLOCK ({}): {}",
                kbs.len(),
                names.join(", ")
            );
        }
        Ok(_) => {
            println!("[FAIL] Keyboards: no readable /dev/input/event* device with KEY_CAPSLOCK");
            all_ok = false;
        }
        Err(e) => {
            println!("[FAIL] Keyboards: {e}");
            all_ok = false;
        }
    }

    match audio::check_default_microphone() {
        Ok(info) => println!("[OK]   Microphone: {info}"),
        Err(e) => {
            println!("[FAIL] Microphone: {e}");
            all_ok = false;
        }
    }

    match inject::check_x11_connection() {
        Ok(info) => println!("[OK]   X11: {info}"),
        Err(e) => {
            println!("[FAIL] X11: {e}");
            all_ok = false;
        }
    }

    if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            print_help();
            return ExitCode::FAILURE;
        }
    };

    if args.help {
        print_help();
        return ExitCode::SUCCESS;
    }

    if args.selftest {
        return run_selftest();
    }

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let overlay = OverlayController::new(Arc::clone(&shutdown_flag));

    if args.dry_run {
        overlay.show_listening();
        overlay.set_text(
            "مرحبا بالعالم — الحين أجرب أحكي بالعربي — 你好世界 — Hold Caps Lock (>0.5s)".to_string(),
        );
        if let Err(e) = overlay::run_overlay(overlay, true, Some(Duration::from_secs(3))) {
            eprintln!("overlay error: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    let overlay_bg = overlay.clone();
    let shutdown_flag_bg = Arc::clone(&shutdown_flag);
    let no_paste = args.no_paste;
    let test_session_secs = args.test_session_secs;

    let bg_handle = std::thread::Builder::new()
        .name("dictation-runtime".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("failed to create tokio runtime: {e}");
                    shutdown_flag_bg.store(true, Ordering::Relaxed);
                    overlay_bg.request_exit();
                    return;
                }
            };
            rt.block_on(async_coordinator(
                overlay_bg,
                shutdown_flag_bg,
                no_paste,
                test_session_secs,
            ));
        })
        .expect("failed to spawn runtime thread");

    if let Err(e) = overlay::run_overlay(overlay, false, None) {
        eprintln!("overlay error: {e}");
        shutdown_flag.store(true, Ordering::Relaxed);
        let _ = bg_handle.join();
        return ExitCode::FAILURE;
    }

    shutdown_flag.store(true, Ordering::Relaxed);
    let _ = bg_handle.join();
    ExitCode::SUCCESS
}

async fn async_coordinator(
    overlay: OverlayController,
    shutdown_flag: Arc<AtomicBool>,
    no_paste: bool,
    test_session_secs: Option<f64>,
) {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (hotkey_tx, mut hotkey_rx) = mpsc::unbounded_channel::<HotkeyEvent>();

    // Ctrl-C / SIGINT handler
    let sig_shutdown_tx = shutdown_tx.clone();
    let sig_flag = Arc::clone(&shutdown_flag);
    let sig_overlay = overlay.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        sig_flag.store(true, Ordering::Relaxed);
        let _ = sig_shutdown_tx.send(true);
        sig_overlay.request_exit();
    });

    if let Some(secs) = test_session_secs {
        let stop_tx = hotkey_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(secs)).await;
            let _ = stop_tx.send(HotkeyEvent::Stopped);
        });
        let final_text =
            run_single_session(&overlay, &mut hotkey_rx, &shutdown_rx, no_paste, true).await;
        println!("FINAL: {final_text}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        shutdown_flag.store(true, Ordering::Relaxed);
        let _ = shutdown_tx.send(true);
        overlay.request_exit();
        return;
    }

    // Hotkey listener
    let hk_overlay = overlay.clone();
    let hk_shutdown_rx = shutdown_rx.clone();
    tokio::spawn(async move {
        if let Err(e) = hotkey::run_hotkey_listener(hotkey_tx, hk_shutdown_rx).await {
            eprintln!("hotkey listener error: {e}");
            hk_overlay.show_error(format!("Hotkey error: {e}"));
        }
    });

    while !*shutdown_rx.borrow() {
        let ev = tokio::select! {
            _ = wait_for_shutdown(&shutdown_rx) => break,
            ev = hotkey_rx.recv() => match ev {
                Some(e) => e,
                None => break,
            }
        };

        match ev {
            HotkeyEvent::Started => {
                let _ =
                    run_single_session(&overlay, &mut hotkey_rx, &shutdown_rx, no_paste, false)
                        .await;
            }
            HotkeyEvent::Stopped => {
                tokio::time::sleep(Duration::from_millis(25)).await;
                inject::toggle_capslock_via_extension().await;
            }
        }
    }
}

async fn wait_for_shutdown(rx: &watch::Receiver<bool>) {
    let mut rx = rx.clone();
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
}

async fn show_brief_error(
    overlay: &OverlayController,
    msg: String,
    shutdown_rx: &watch::Receiver<bool>,
) {
    eprintln!("overlay error: {msg}");
    overlay.show_error(msg);
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(2500)) => {}
        _ = wait_for_shutdown(shutdown_rx) => {}
    }
    overlay.hide();
}

async fn finalize_and_paste(
    final_out: &str,
    injector: &Option<X11Injector>,
    overlay: &OverlayController,
    paste_error: &mut Option<String>,
    allow_paste: bool,
    is_test_session: bool,
) {
    if final_out.is_empty() {
        return;
    }
    if let Err(e) = inject::copy_to_clipboard(final_out) {
        eprintln!("clipboard error: {e}");
        *paste_error = Some(format!("Clipboard error: {e}"));
        return;
    }
    let _ = inject::copy_to_primary(final_out);

    if !allow_paste {
        return;
    }

    tokio::time::sleep(Duration::from_millis(40)).await;
    if inject::type_text_via_extension(final_out).await {
        if is_test_session {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        return;
    }

    if let Some(inj) = injector.as_ref() {
        if !inj.is_window_focused(overlay.overlay_xid())
            && inj.has_real_x11_window_focus(overlay.overlay_xid())
        {
            let chord = inj.paste_chord_for_focused(overlay.overlay_xid());
            if let Err(e) = inj.send_paste_chord(chord) {
                eprintln!("paste chord failed: {e}");
                *paste_error = Some(format!("Paste failed (copied to clipboard): {e}"));
                return;
            }
            if is_test_session {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    }
}

async fn run_single_session(
    overlay: &OverlayController,
    hotkey_rx: &mut mpsc::UnboundedReceiver<HotkeyEvent>,
    shutdown_rx: &watch::Receiver<bool>,
    no_paste: bool,
    is_test_session: bool,
) -> String {
    let creds = match stt::load_auth_credentials() {
        Ok(c) => c,
        Err(e) => {
            show_brief_error(overlay, e.to_string(), shutdown_rx).await;
            return String::new();
        }
    };

    overlay.show_listening();

    let allow_paste = !no_paste;
    let mut paste_error: Option<String> = None;
    let injector = if no_paste {
        None
    } else {
        match X11Injector::connect() {
            Ok(inj) => Some(inj),
            Err(e) => {
                eprintln!("X11 paste unavailable: {e}");
                None
            }
        }
    };

    let (audio_tx, audio_rx) = mpsc::channel::<Vec<u8>>(64);
    let (audio_err_tx, mut audio_err_rx) = mpsc::unbounded_channel::<String>();
    let capture = match AudioCapture::start(audio_tx, audio_err_tx) {
        Ok(c) => Some(c),
        Err(e) => {
            show_brief_error(overlay, format!("Mic error: {e}"), shutdown_rx).await;
            return String::new();
        }
    };

    let (stop_tx, stop_rx) = mpsc::channel::<()>(1);
    let (stt_tx, mut stt_rx) = mpsc::unbounded_channel::<SttEvent>();
    tokio::spawn(stt::run_dictation_session(
        creds,
        audio_rx,
        stop_rx,
        stt_tx,
    ));

    let mut capture = capture;
    let mut latest_text = String::new();
    let mut released = false;
    let finalize_deadline = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(finalize_deadline);

    loop {
        tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                if let Some(c) = capture.take() {
                    c.stop();
                }
                overlay.hide();
                return latest_text;
            }
            maybe_hk = hotkey_rx.recv(), if !released => {
                if matches!(maybe_hk, Some(HotkeyEvent::Stopped) | None) {
                    released = true;
                    if let Some(c) = capture.take() {
                        c.stop();
                    }
                    let _ = stop_tx.send(()).await;
                    overlay.set_finalizing();
                    if !is_test_session && maybe_hk == Some(HotkeyEvent::Stopped) {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        inject::toggle_capslock_via_extension().await;
                    }
                    finalize_deadline
                        .as_mut()
                        .reset(tokio::time::Instant::now() + Duration::from_secs(2));
                }
            }
            _ = &mut finalize_deadline, if released => {
                finalize_and_paste(&latest_text, &injector, overlay, &mut paste_error, allow_paste, is_test_session).await;
                if let Some(err) = paste_error {
                    show_brief_error(overlay, err, shutdown_rx).await;
                } else {
                    overlay.hide();
                }
                return latest_text;
            }
            maybe_stt = stt_rx.recv() => {
                match maybe_stt {
                    Some(SttEvent::TranscriptUpdated { full_text }) => {
                        latest_text = full_text.clone();
                        overlay.set_text(full_text);
                    }
                    Some(SttEvent::Finished { final_text }) => {
                        if let Some(c) = capture.take() {
                            c.stop();
                        }
                        let final_out = if final_text.is_empty() {
                            latest_text.clone()
                        } else {
                            final_text
                        };
                        finalize_and_paste(&final_out, &injector, overlay, &mut paste_error, allow_paste, is_test_session).await;
                        if let Some(err) = paste_error {
                            show_brief_error(overlay, err, shutdown_rx).await;
                        } else {
                            overlay.hide();
                        }
                        return final_out;
                    }
                    Some(SttEvent::Error(err)) => {
                        if let Some(c) = capture.take() {
                            c.stop();
                        }
                        if !latest_text.is_empty() {
                            let _ = inject::copy_to_clipboard(&latest_text);
                        }
                        eprintln!("STT error: {err}");
                        show_brief_error(overlay, err, shutdown_rx).await;
                        return latest_text;
                    }
                    None => {
                        if let Some(c) = capture.take() {
                            c.stop();
                        }
                        finalize_and_paste(&latest_text, &injector, overlay, &mut paste_error, allow_paste, is_test_session).await;
                        if let Some(err) = paste_error {
                            show_brief_error(overlay, err, shutdown_rx).await;
                        } else {
                            overlay.hide();
                        }
                        return latest_text;
                    }
                }
            }
            maybe_audio_err = audio_err_rx.recv(), if !released => {
                if let Some(err) = maybe_audio_err {
                    eprintln!("audio stream warning: {err}");
                    paste_error = Some(err);
                }
            }
        }
    }
}
