use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use clap::{Parser, ValueEnum};
use futures_util::{SinkExt, StreamExt};
use http::Request;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const APP_VERSION: &str = "26.1204.51411";
const ORIGINATOR: &str = "Codex Desktop";
const API_BASE: &str = "https://chatgpt.com/backend-api";
const CHROME_MAJOR: &str = "158";
const STREAM_RATE: u32 = 48000;

fn user_agent() -> String {
    format!("{ORIGINATOR}/{APP_VERSION} (X11; Linux; x64)")
}

#[derive(Copy, Clone, Debug, ValueEnum, PartialEq, Eq)]
enum Mode {
    Auto,
    Stream,
    Batch,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum Surface {
    Composer,
    Global,
}

impl Surface {
    fn as_str(self) -> &'static str {
        match self {
            Surface::Composer => "composer",
            Surface::Global => "global",
        }
    }
}

#[derive(Parser, Debug)]
#[command(about = "ChatGPT desktop dictation over the official endpoints")]
struct Args {
    /// Audio/video file, or - for stdin
    audio: Option<String>,
    #[arg(long, value_enum, default_value_t = Mode::Auto)]
    mode: Mode,
    /// BCP-47 language; omit for auto-detect
    #[arg(long)]
    language: Option<String>,
    #[arg(long, value_enum, default_value_t = Surface::Composer)]
    surface: Surface,
    /// Print streaming partials to stderr
    #[arg(long)]
    partials: bool,
    /// Stream raw s16le/48k/mono from stdin as it arrives (implies -)
    #[arg(long)]
    live: bool,
    /// Print full JSON result
    #[arg(long)]
    json: bool,
    #[arg(long)]
    selftest: bool,
}

fn auth_file_path() -> PathBuf {
    let home = env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".codex").join("auth.json")
}

fn token_expiry(token: &str) -> Option<f64> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let val: Value = serde_json::from_slice(&decoded).ok()?;
    val.get("exp")?.as_f64()
}

fn load_auth() -> Result<(String, String), String> {
    let env_token = env::var("CHATGPT_ACCESS_TOKEN").ok().filter(|s| !s.is_empty());
    let env_account = env::var("CHATGPT_ACCOUNT_ID").ok().filter(|s| !s.is_empty());
    if let (Some(t), Some(a)) = (env_token.clone(), env_account.clone()) {
        return Ok((t, a));
    }

    let path = auth_file_path();
    if !path.exists() {
        return Err(format!(
            "no auth: set CHATGPT_ACCESS_TOKEN/CHATGPT_ACCOUNT_ID or provide {}",
            path.display()
        ));
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let data: Value = serde_json::from_str(&raw).map_err(|e| format!("invalid JSON in {}: {e}", path.display()))?;
    let tokens = data.get("tokens").and_then(|v| v.as_object());
    let token = env_token.or_else(|| tokens.and_then(|t| t.get("access_token")).and_then(|v| v.as_str()).map(String::from));
    let account = env_account.or_else(|| tokens.and_then(|t| t.get("account_id")).and_then(|v| v.as_str()).map(String::from));

    let (Some(token), Some(account)) = (token, account) else {
        return Err(format!("{} has no tokens.access_token / tokens.account_id", path.display()));
    };

    if let Some(exp) = token_expiry(&token) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        if exp < now {
            return Err(format!(
                "access token expired; let the ChatGPT app or Codex CLI refresh {} (do not run a second refresh loop)",
                path.display()
            ));
        }
    }
    Ok((token, account))
}

fn run_ffmpeg(args: &[&str]) -> Result<(), String> {
    let status = Command::new("ffmpeg")
        .arg("-y")
        .arg("-loglevel")
        .arg("error")
        .args(args)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("ffmpeg is required to decode audio: {e}"))?;
    if !status.success() {
        return Err(format!("ffmpeg exited with status {status}"));
    }
    Ok(())
}

fn to_pcm16(path: &str, rate: u32) -> Result<Vec<u8>, String> {
    let tmp = env::temp_dir().join(format!("chatgpt-stt-{}.raw", Uuid::new_v4()));
    let tmp_str = tmp.to_string_lossy().into_owned();
    let rate_str = rate.to_string();
    let res = run_ffmpeg(&[
        "-i", path, "-vn", "-ac", "1", "-ar", &rate_str, "-f", "s16le", "-acodec", "pcm_s16le", &tmp_str,
    ]);
    let bytes = if res.is_ok() {
        fs::read(&tmp).map_err(|e| format!("failed to read decoded PCM: {e}"))
    } else {
        Err(res.unwrap_err())
    };
    let _ = fs::remove_file(&tmp);
    bytes
}

fn to_webm_opus(path: &str) -> Result<Vec<u8>, String> {
    let tmp = env::temp_dir().join(format!("chatgpt-stt-{}.webm", Uuid::new_v4()));
    let tmp_str = tmp.to_string_lossy().into_owned();
    let res = run_ffmpeg(&[
        "-i", path, "-vn", "-ac", "1", "-ar", "48000", "-c:a", "libopus", "-b:a", "64k", &tmp_str,
    ]);
    let bytes = if res.is_ok() {
        fs::read(&tmp).map_err(|e| format!("failed to read webm output: {e}"))
    } else {
        Err(res.unwrap_err())
    };
    let _ = fs::remove_file(&tmp);
    bytes
}

fn session_start_config(language: Option<&str>, rate: u32, segments: bool, asset: bool) -> Value {
    let mut map = serde_json::Map::new();
    if let Some(lang) = language {
        map.insert("language".into(), json!(lang));
    }
    map.insert("input_audio_format".into(), json!("pcm16"));
    map.insert("sample_rate_hz".into(), json!(rate));
    map.insert("num_channels".into(), json!(1));
    map.insert("max_buffer_size_bytes".into(), json!(4194304));
    map.insert("max_utterance_duration_ms".into(), json!(30000));
    map.insert("session_ttl_ms".into(), json!(300000));
    map.insert("provider_mode".into(), json!("streaming_sse"));
    map.insert(
        "transcript_delivery_mode".into(),
        json!(if segments { "segment" } else { "final_only" }),
    );
    if asset {
        map.insert("session_asset_mode".into(), json!("session_wav"));
        map.insert("session_asset_delivery_mode".into(), json!("reserved"));
    }
    map.insert(
        "vad".into(),
        json!({
            "type": "server_vad",
            "threshold": 0.5,
            "prefix_padding_ms": 300,
            "silence_duration_ms": 500
        }),
    );
    Value::Object(map)
}

fn build_multipart(audio: &[u8], content_type: &str, filename: &str, language: Option<&str>) -> (Vec<u8>, String) {
    let boundary = format!("----codex-transcribe-{}", Uuid::new_v4());
    let mut body = Vec::with_capacity(audio.len() + 512);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(format!("Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n").as_bytes());
    body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(audio);
    body.extend_from_slice(b"\r\n");
    if let Some(lang) = language {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(b"Content-Disposition: form-data; name=\"language\"\r\n\r\n");
        body.extend_from_slice(format!("{lang}\r\n").as_bytes());
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (body, boundary)
}

async fn transcribe_stream(
    path: Option<&str>,
    token: &str,
    account: &str,
    language: Option<&str>,
    surface: &str,
    partials: bool,
    asset: bool,
    live: bool,
) -> Result<Value, String> {
    let pcm = if live {
        None
    } else {
        let p = path.ok_or_else(|| "audio path required".to_string())?;
        Some(to_pcm16(p, STREAM_RATE)?)
    };

    let sid = Uuid::new_v4().to_string();
    let aid = Uuid::new_v4().to_string();
    let start = json!({
        "type": "session.start",
        "dictation_session_id": sid,
        "attempt_id": aid,
        "client_capabilities": ["server_stop_requested"],
        "config": session_start_config(language, STREAM_RATE, true, asset),
    });

    let uri = format!(
        "wss://chatgpt.com/backend-api/dictation/stream?dictation_surface={surface}&client_type=desktop"
    );
    let req = Request::builder()
        .method("GET")
        .uri(&uri)
        .header("Host", "chatgpt.com")
        .header("Accept-Language", "en-US")
        .header("Authorization", format!("Bearer {token}"))
        .header("ChatGPT-Account-Id", account)
        .header("originator", ORIGINATOR)
        .header("User-Agent", user_agent())
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", generate_key())
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Protocol", "chatgpt-dictation, codex-desktop")
        .body(())
        .map_err(|e| format!("failed to build WebSocket request: {e}"))?;

    let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(15), connect_async(req))
        .await
        .map_err(|_| "WebSocket connect timed out".to_string())?
        .map_err(|e| format!("WebSocket connection failed: {e}"))?;

    let (mut write, mut read) = ws_stream.split();
    write
        .send(Message::Text(start.to_string().into()))
        .await
        .map_err(|e| format!("failed to send session.start: {e}"))?;

    let closed = std::sync::Arc::new(Notify::new());
    let closed_rx = closed.clone();

    let (stop_tx, mut stop_rx) = tokio::sync::mpsc::channel::<()>(1);

    let reader = tokio::spawn(async move {
        let mut finals: Vec<String> = Vec::new();
        let mut segments: Vec<String> = Vec::new();
        let mut asset_ptr: Value = Value::Null;
        let mut events: usize = 0;

        while let Some(msg_res) = read.next().await {
            let msg = msg_res.map_err(|e| format!("WebSocket read error: {e}"))?;
            let Message::Text(txt) = msg else {
                continue;
            };
            events += 1;
            let ev: Value = serde_json::from_str(&txt)
                .map_err(|e| format!("invalid server JSON: {e}"))?;
            let kind = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match kind {
                "transcript.segment" => {
                    let t = ev.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    segments.push(t.to_string());
                    if partials {
                        eprint!("{t}\r");
                        let _ = io::stderr().flush();
                    }
                }
                "transcript.final" => {
                    let t = ev.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    finals.push(t.to_string());
                }
                "transcript.failed" | "session.error" => {
                    let err_val = ev.get("error").cloned().unwrap_or(Value::Null);
                    return Err(format!("{kind}: {err_val}"));
                }
                "session.stop_requested" => {
                    let _ = stop_tx.try_send(());
                }
                "asset.ready" | "asset.committed" => {
                    asset_ptr = ev.get("asset_pointer").cloned().unwrap_or(Value::Null);
                }
                "session.updated" => {
                    let status = ev
                        .get("session")
                        .and_then(|s| s.get("status"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if status == "closed" {
                        closed.notify_one();
                        break;
                    }
                }
                _ => {}
            }
        }
        Ok((finals, segments, asset_ptr, events))
    });

    let frame_bytes = 2048 * 2;
    let mut server_stopped = false;
    if live {
        let mut stdin = tokio::io::stdin();
        let mut buf = vec![0u8; frame_bytes];
        while !server_stopped {
            let mut filled = 0;
            while filled < frame_bytes {
                tokio::select! {
                    _ = stop_rx.recv() => {
                        server_stopped = true;
                        break;
                    }
                    n = stdin.read(&mut buf[filled..]) => {
                        let n = n.map_err(|e| format!("stdin read error: {e}"))?;
                        if n == 0 {
                            break;
                        }
                        filled += n;
                    }
                }
                if filled == 0 {
                    break;
                }
            }
            if server_stopped || filled == 0 {
                break;
            }
            if filled % 2 == 1 {
                buf[filled] = 0;
                filled += 1;
            }
            let payload = json!({
                "type": "audio.append",
                "audio": B64.encode(&buf[..filled]),
            });
            write
                .send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|e| format!("failed to send audio frame: {e}"))?;
            if filled < frame_bytes {
                break;
            }
        }
    } else if let Some(pcm_data) = pcm {
        let started = Instant::now();
        let mut offset = 0;
        while offset < pcm_data.len() && !server_stopped {
            let end = (offset + frame_bytes).min(pcm_data.len());
            let payload = json!({
                "type": "audio.append",
                "audio": B64.encode(&pcm_data[offset..end]),
            });
            write
                .send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|e| format!("failed to send audio frame: {e}"))?;
            offset = end;
            let expected = Duration::from_secs_f64((offset as f64) / 2.0 / (STREAM_RATE as f64));
            if let Some(delay) = expected.checked_sub(started.elapsed()) {
                tokio::select! {
                    _ = stop_rx.recv() => {
                        server_stopped = true;
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            } else if stop_rx.try_recv().is_ok() {
                server_stopped = true;
            }
        }
    }

    if !server_stopped {
        let silence = vec![0u8; 2 * (STREAM_RATE as usize / 4)];
        let _ = write
            .send(Message::Text(
                json!({"type": "audio.append", "audio": B64.encode(&silence)}).to_string().into(),
            ))
            .await;
    }
    let _ = write
        .send(Message::Text(json!({"type": "session.close"}).to_string().into()))
        .await;

    let _ = tokio::time::timeout(Duration::from_secs(60), closed_rx.notified()).await;
    let _ = write.close().await;

    let reader_abort = reader.abort_handle();
    let (finals, segments, asset_ptr, events) = match tokio::time::timeout(Duration::from_secs(2), reader).await {
        Ok(Ok(res)) => res?,
        Ok(Err(e)) => return Err(format!("reader task panicked: {e}")),
        Err(_) => {
            reader_abort.abort();
            return Err("timed out waiting for WebSocket reader to finish".to_string());
        }
    };

    if partials {
        eprintln!();
    }

    let text = finals
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let segs: Vec<String> = segments
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Ok(json!({
        "text": text.trim(),
        "segments": segs,
        "mode": "stream",
        "session_id": sid,
        "attempt_id": aid,
        "asset": asset_ptr,
        "events": events,
    }))
}

async fn transcribe_batch(
    path: &str,
    token: &str,
    account: &str,
    language: Option<&str>,
) -> Result<Value, String> {
    let audio = to_webm_opus(path)?;
    let (body, boundary) = build_multipart(&audio, "audio/webm", "codex.webm", language);
    let url = format!("{API_BASE}/transcribe");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;

    let resp = client
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("ChatGPT-Account-Id", account)
        .header("originator", ORIGINATOR)
        .header("User-Agent", user_agent())
        .header("X-OpenAI-Attach-Auth", "1")
        .header("sec-ch-ua", format!("\"Chromium\";v=\"{CHROME_MAJOR}\""))
        .header("sec-ch-ua-mobile", "?0")
        .header("sec-ch-ua-platform", "\"Linux\"")
        .header("Accept", "*/*")
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .map_err(|e| format!("batch request failed: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| format!("failed to read response: {e}"))?;
    if !status.is_success() {
        let preview: String = text.chars().take(300).collect();
        return Err(format!("transcribe failed: HTTP {status}: {preview}"));
    }
    let data: Value = serde_json::from_str(&text).map_err(|e| format!("invalid batch JSON: {e}"))?;
    Ok(json!({
        "text": data.get("text").and_then(|v| v.as_str()).unwrap_or(""),
        "asset": data.get("asset_pointer").cloned().unwrap_or(Value::Null),
        "asset_ttl": data.get("asset_ttl").cloned().unwrap_or(Value::Null),
        "mode": "batch",
    }))
}

fn selftest() {
    let cfg = session_start_config(None, STREAM_RATE, true, true);
    assert_eq!(cfg["input_audio_format"], "pcm16");
    assert_eq!(cfg["sample_rate_hz"], STREAM_RATE);
    assert_eq!(cfg["num_channels"], 1);
    assert_eq!(
        cfg["vad"],
        json!({"type": "server_vad", "threshold": 0.5, "prefix_padding_ms": 300, "silence_duration_ms": 500})
    );
    assert!(cfg.get("language").is_none());
    let (body, boundary) = build_multipart(b"abc", "audio/webm", "codex.webm", Some("en"));
    let prefix = format!("--{boundary}\r\n").into_bytes();
    let suffix = format!("--{boundary}--\r\n").into_bytes();
    assert!(body.starts_with(&prefix));
    assert!(body.ends_with(&suffix));
    assert_eq!(user_agent(), "Codex Desktop/26.1204.51411 (X11; Linux; x64)");
    println!("selftest ok");
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    if args.selftest {
        selftest();
        return;
    }

    let mut temp_path: Option<PathBuf> = None;
    let mut mode = args.mode;
    let audio_path: Option<String> = if args.live {
        if let Some(ref a) = args.audio {
            if a != "-" {
                eprintln!("error: --live reads raw PCM from stdin; no file argument");
                std::process::exit(2);
            }
        }
        if mode == Mode::Auto {
            mode = Mode::Stream;
        }
        None
    } else {
        let Some(ref a) = args.audio else {
            eprintln!("error: audio file required (or --selftest)");
            std::process::exit(2);
        };
        if a == "-" {
            let mut data = Vec::new();
            if let Err(e) = io::stdin().read_to_end(&mut data) {
                eprintln!("failed to read stdin: {e}");
                std::process::exit(1);
            }
            let tmp = env::temp_dir().join(format!("chatgpt-stt-stdin-{}.bin", Uuid::new_v4()));
            if let Err(e) = fs::write(&tmp, &data) {
                eprintln!("failed to write temp file: {e}");
                std::process::exit(1);
            }
            temp_path = Some(tmp.clone());
            Some(tmp.to_string_lossy().into_owned())
        } else {
            if !Path::new(a).exists() {
                eprintln!("file not found: {a}");
                std::process::exit(1);
            }
            Some(a.clone())
        }
    };

    let (token, account) = match load_auth() {
        Ok(auth) => auth,
        Err(e) => {
            if let Some(ref p) = temp_path {
                let _ = fs::remove_file(p);
            }
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let res = match mode {
        Mode::Stream => {
            transcribe_stream(
                audio_path.as_deref(),
                &token,
                &account,
                args.language.as_deref(),
                args.surface.as_str(),
                args.partials || args.live,
                true,
                args.live,
            )
            .await
        }
        Mode::Auto => {
            match transcribe_stream(
                audio_path.as_deref(),
                &token,
                &account,
                args.language.as_deref(),
                args.surface.as_str(),
                args.partials || args.live,
                true,
                args.live,
            )
            .await
            {
                Ok(v) => Ok(v),
                Err(e) => {
                    if args.live {
                        Err("live audio requires --mode stream".to_string())
                    } else {
                        eprintln!("stream failed ({e}); falling back to batch");
                        transcribe_batch(
                            audio_path.as_deref().unwrap_or(""),
                            &token,
                            &account,
                            args.language.as_deref(),
                        )
                        .await
                    }
                }
            }
        }
        Mode::Batch => {
            if args.live {
                Err("live audio requires --mode stream".to_string())
            } else {
                transcribe_batch(
                    audio_path.as_deref().unwrap_or(""),
                    &token,
                    &account,
                    args.language.as_deref(),
                )
                .await
            }
        }
    };

    if let Some(ref p) = temp_path {
        let _ = fs::remove_file(p);
    }

    match res {
        Ok(val) => {
            if args.json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                println!("{}", val.get("text").and_then(|v| v.as_str()).unwrap_or(""));
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
