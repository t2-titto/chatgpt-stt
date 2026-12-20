use serde_json::{json, Value};
use std::env;
use std::os::fd::{FromRawFd, IntoRawFd};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::signal::unix::{signal, SignalKind};
use tokio::time::Instant;

const DEFAULT_MAX_RECORD_SECONDS: u64 = 120;

fn max_record_seconds() -> u64 {
    if let Ok(raw) = env::var("CHATGPT_STT_MAX_RECORD_SECONDS") {
        if let Ok(val) = raw.trim().parse::<u64>() {
            if val > 0 {
                return val.min(300);
            }
        }
    }
    DEFAULT_MAX_RECORD_SECONDS
}

fn find_chatgpt_stt_bin() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("chatgpt-stt");
            if sibling.exists() {
                return sibling;
            }
        }
    }
    PathBuf::from("chatgpt-stt")
}

fn send_unix_signal(child: &Child, sig: libc::c_int) {
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, sig);
        }
    }
}

async fn reap_child(child: &mut Child, sig: libc::c_int, timeout: Duration) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    send_unix_signal(child, sig);
    if tokio::time::timeout(timeout, child.wait()).await.is_ok() {
        return;
    }
    send_unix_signal(child, libc::SIGTERM);
    if tokio::time::timeout(Duration::from_millis(1500), child.wait())
        .await
        .is_ok()
    {
        return;
    }
    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

async fn drain_reader<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> String {
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf).await;
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::main]
async fn main() {
    let mut sig_usr1 = match signal(SignalKind::user_defined1()) {
        Ok(s) => s,
        Err(e) => {
            println!("{}", json!({"error": format!("Failed to register SIGUSR1: {e}")}));
            std::process::exit(1);
        }
    };
    let mut sig_term = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(e) => {
            println!("{}", json!({"error": format!("Failed to register SIGTERM: {e}")}));
            std::process::exit(1);
        }
    };
    let mut sig_int = match signal(SignalKind::interrupt()) {
        Ok(s) => s,
        Err(e) => {
            println!("{}", json!({"error": format!("Failed to register SIGINT: {e}")}));
            std::process::exit(1);
        }
    };

    let mut recorder = match Command::new("parec")
        .args(["--latency-msec=40", "--format=s16le", "--rate=48000", "--channels=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            println!("{}", json!({"error": format!("Could not start microphone capture: {e}")}));
            std::process::exit(1);
        }
    };

    let rec_stdout = recorder.stdout.take().expect("parec stdout piped");
    let rec_stderr = recorder.stderr.take().expect("parec stderr piped");

    let std_rec_stdout = match rec_stdout.into_owned_fd() {
        Ok(fd) => unsafe { Stdio::from_raw_fd(fd.into_raw_fd()) },
        Err(e) => {
            reap_child(&mut recorder, libc::SIGTERM, Duration::from_secs(2)).await;
            println!("{}", json!({"error": format!("Failed to pipe audio stream: {e}")}));
            std::process::exit(1);
        }
    };

    let stt_bin = find_chatgpt_stt_bin();
    let mut transcriber = match Command::new(&stt_bin)
        .args(["--live", "--mode", "stream", "--json"])
        .stdin(std_rec_stdout)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            reap_child(&mut recorder, libc::SIGTERM, Duration::from_secs(2)).await;
            println!("{}", json!({"error": format!("Could not start the transcriber: {e}")}));
            std::process::exit(1);
        }
    };

    let tr_stdout = transcriber.stdout.take().expect("transcriber stdout piped");
    let tr_stderr = transcriber.stderr.take().expect("transcriber stderr piped");

    let rec_err_task = tokio::spawn(drain_reader(rec_stderr));
    let tr_out_task = tokio::spawn(drain_reader(tr_stdout));
    let tr_err_task = tokio::spawn(drain_reader(tr_stderr));

    let max_secs = max_record_seconds();
    let deadline = Instant::now() + Duration::from_secs(max_secs);

    let mut cancelled = false;
    let mut limit_reached = false;

    loop {
        if let Ok(Some(_)) = transcriber.try_wait() {
            break;
        }
        if let Ok(Some(_)) = recorder.try_wait() {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            limit_reached = true;
            break;
        }
        let step = (deadline - now).min(Duration::from_millis(100));
        tokio::select! {
            _ = sig_usr1.recv() => {
                break;
            }
            _ = sig_term.recv() => {
                cancelled = true;
                break;
            }
            _ = sig_int.recv() => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep(step) => {}
        }
    }

    if cancelled {
        reap_child(&mut recorder, libc::SIGTERM, Duration::from_secs(2)).await;
        reap_child(&mut transcriber, libc::SIGTERM, Duration::from_secs(2)).await;
        println!("{}", json!({"cancelled": true}));
        return;
    }

    reap_child(&mut recorder, libc::SIGINT, Duration::from_secs(6)).await;

    let trans_deadline = Instant::now() + Duration::from_secs(75);
    let status = loop {
        let now = Instant::now();
        if now >= trans_deadline {
            reap_child(&mut transcriber, libc::SIGKILL, Duration::from_secs(2)).await;
            println!("{}", json!({"error": "Transcription timed out. Try again with a shorter dictation."}));
            std::process::exit(1);
        }
        let wait_step = trans_deadline - now;
        tokio::select! {
            res = transcriber.wait() => {
                match res {
                    Ok(st) => break st,
                    Err(e) => {
                        reap_child(&mut transcriber, libc::SIGKILL, Duration::from_secs(2)).await;
                        println!("{}", json!({"error": format!("Transcriber wait error: {e}")}));
                        std::process::exit(1);
                    }
                }
            }
            _ = sig_term.recv() => {
                reap_child(&mut transcriber, libc::SIGTERM, Duration::from_secs(2)).await;
                println!("{}", json!({"cancelled": true}));
                return;
            }
            _ = sig_int.recv() => {
                reap_child(&mut transcriber, libc::SIGTERM, Duration::from_secs(2)).await;
                println!("{}", json!({"cancelled": true}));
                return;
            }
            _ = tokio::time::sleep(wait_step) => {}
        }
    };

    let rec_err = rec_err_task.await.unwrap_or_default();
    let tr_out = tr_out_task.await.unwrap_or_default();
    let tr_err = tr_err_task.await.unwrap_or_default();

    if !status.success() {
        let msg = tr_err
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .or_else(|| rec_err.lines().rfind(|l| !l.trim().is_empty()))
            .map(|s| s.chars().take(240).collect::<String>())
            .unwrap_or_else(|| format!("transcriber exited {status}"));
        println!("{}", json!({"error": msg}));
        std::process::exit(1);
    }

    let mut result: Value = match serde_json::from_str(&tr_out) {
        Ok(v) => v,
        Err(_) => {
            println!("{}", json!({"error": "Transcriber returned an unreadable response."}));
            std::process::exit(1);
        }
    };

    if let Some(obj) = result.as_object_mut() {
        obj.insert("recording_limit_reached".into(), json!(limit_reached));
    }
    println!("{}", serde_json::to_string(&result).unwrap());
}
