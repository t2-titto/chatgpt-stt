use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

pub const DICTATION_WS_URL: &str =
    "wss://chatgpt.com/backend-api/dictation/stream?dictation_surface=composer&client_type=desktop";
pub const USER_AGENT: &str = "Codex Desktop/26.1204.51411 (X11; Linux; x64)";
pub const ZERO_PCM_250MS_BYTES: usize = 48_000 / 4 * 2; // 24000 bytes (12000 i16 samples)

#[derive(Debug, Clone)]
pub struct AuthCredentials {
    pub access_token: String,
    pub account_id: String,
}

pub fn auth_file_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME environment variable is not set")?;
    Ok(PathBuf::from(home).join(".codex").join("auth.json"))
}

/// Read `~/.codex/auth.json` fresh and validate that `access_token` is present and not expired.
/// Never logs the token and never writes to the file.
pub fn load_auth_credentials() -> Result<AuthCredentials> {
    let path = auth_file_path()?;
    let contents = fs::read_to_string(&path)
        .map_err(|_| anyhow::anyhow!("sign in / refresh the desktop app"))?;
    parse_and_validate_auth_json(&contents, current_unix_secs())
}

pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn parse_and_validate_auth_json(json_str: &str, now_secs: u64) -> Result<AuthCredentials> {
    let v: Value = serde_json::from_str(json_str)
        .map_err(|_| anyhow::anyhow!("sign in / refresh the desktop app"))?;

    let tokens = v
        .get("tokens")
        .ok_or_else(|| anyhow::anyhow!("sign in / refresh the desktop app"))?;

    let access_token = tokens
        .get("access_token")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("sign in / refresh the desktop app"))?
        .to_string();

    let account_id = tokens
        .get("account_id")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("sign in / refresh the desktop app"))?
        .to_string();

    if is_jwt_expired(&access_token, now_secs) {
        anyhow::bail!("sign in / refresh the desktop app");
    }

    Ok(AuthCredentials {
        access_token,
        account_id,
    })
}

fn is_jwt_expired(token: &str, now_secs: u64) -> bool {
    let mut parts = token.split('.');
    let _header = match parts.next() {
        Some(h) => h,
        None => return true,
    };
    let payload_b64 = match parts.next() {
        Some(p) => p,
        None => return true,
    };
    // Strip any optional '=' padding so URL_SAFE_NO_PAD handles both padded and unpadded JWTs.
    let payload_trimmed = payload_b64.trim_end_matches('=');
    let payload_bytes = match URL_SAFE_NO_PAD.decode(payload_trimmed) {
        Ok(b) => b,
        Err(_) => return true,
    };
    let claims: Value = match serde_json::from_slice(&payload_bytes) {
        Ok(c) => c,
        Err(_) => return true,
    };
    match claims.get("exp").and_then(|e| e.as_u64()) {
        Some(exp) => exp <= now_secs,
        None => false,
    }
}

#[derive(Debug, Serialize)]
pub struct SessionStartMessage {
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub dictation_session_id: String,
    pub attempt_id: String,
    pub client_capabilities: Vec<&'static str>,
    pub config: SessionConfig,
}

#[derive(Debug, Serialize)]
pub struct SessionConfig {
    pub input_audio_format: &'static str,
    pub sample_rate_hz: u32,
    pub num_channels: u8,
    pub max_buffer_size_bytes: u32,
    pub max_utterance_duration_ms: u32,
    pub session_ttl_ms: u32,
    pub provider_mode: &'static str,
    pub transcript_delivery_mode: &'static str,
    pub vad: VadConfig,
}

#[derive(Debug, Serialize)]
pub struct VadConfig {
    #[serde(rename = "type")]
    pub vad_type: &'static str,
    pub threshold: f32,
    pub prefix_padding_ms: u32,
    pub silence_duration_ms: u32,
}

impl SessionStartMessage {
    pub fn new(dictation_session_id: String, attempt_id: String) -> Self {
        Self {
            msg_type: "session.start",
            dictation_session_id,
            attempt_id,
            client_capabilities: vec!["server_stop_requested"],
            config: SessionConfig {
                input_audio_format: "pcm16",
                sample_rate_hz: 48000,
                num_channels: 1,
                max_buffer_size_bytes: 4194304,
                max_utterance_duration_ms: 30000,
                session_ttl_ms: 300000,
                provider_mode: "streaming_sse",
                transcript_delivery_mode: "segment",
                vad: VadConfig {
                    vad_type: "server_vad",
                    threshold: 0.5,
                    prefix_padding_ms: 300,
                    silence_duration_ms: 500,
                },
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AudioAppendMessage {
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub audio: String,
}

impl AudioAppendMessage {
    pub fn from_pcm_bytes(bytes: &[u8]) -> Self {
        Self {
            msg_type: "audio.append",
            audio: BASE64_STD.encode(bytes),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SessionCloseMessage {
    #[serde(rename = "type")]
    pub msg_type: &'static str,
}

impl SessionCloseMessage {
    pub fn new() -> Self {
        Self {
            msg_type: "session.close",
        }
    }
}

/// Diff between previously inserted text and the latest full transcript.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDiff {
    pub backspaces: usize,
    pub insert: String,
}

/// Compute how many characters to backspace from `old` and what suffix to type to reach `new`.
#[allow(dead_code)]
pub fn compute_text_diff(old: &str, new: &str) -> TextDiff {
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();

    let common = old_chars
        .iter()
        .zip(new_chars.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let backspaces = old_chars.len() - common;
    let insert: String = new_chars[common..].iter().collect();
    TextDiff { backspaces, insert }
}

/// Tracks finalized utterances and the current provisional utterance revision.
#[derive(Debug, Default)]
pub struct TranscriptState {
    finalized: String,
    provisional_utterance_id: Option<String>,
    provisional_revision: u64,
    provisional_text: String,
}

impl TranscriptState {
    pub fn apply_segment(&mut self, utterance_id: &str, revision: u64, text: &str) {
        let same_utterance = self
            .provisional_utterance_id
            .as_deref()
            .map_or(false, |id| id == utterance_id);
        if same_utterance && revision < self.provisional_revision {
            return;
        }
        self.provisional_utterance_id = Some(utterance_id.to_string());
        self.provisional_revision = revision;
        self.provisional_text = text.to_string();
    }

    pub fn apply_final(&mut self, utterance_id: &str, text: &str) {
        if self.provisional_utterance_id.as_deref() == Some(utterance_id) {
            self.provisional_utterance_id = None;
            self.provisional_revision = 0;
            self.provisional_text.clear();
        }
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            append_with_space(&mut self.finalized, trimmed);
        }
    }

    pub fn full_text(&self) -> String {
        let mut out = self.finalized.clone();
        let prov = self.provisional_text.trim();
        if !prov.is_empty() {
            append_with_space(&mut out, prov);
        }
        out
    }

    #[allow(dead_code)]
    pub fn finalized_text(&self) -> &str {
        &self.finalized
    }
}

fn append_with_space(dst: &mut String, piece: &str) {
    if !dst.is_empty()
        && !dst.ends_with(char::is_whitespace)
        && !piece.starts_with(char::is_whitespace)
    {
        dst.push(' ');
    }
    dst.push_str(piece);
}

#[derive(Debug, Clone)]
pub enum SttEvent {
    TranscriptUpdated { full_text: String },
    Finished { final_text: String },
    Error(String),
}

#[derive(Debug, Deserialize)]
struct ServerEnvelope {
    #[serde(rename = "type")]
    msg_type: String,
    utterance_id: Option<String>,
    revision: Option<u64>,
    text: Option<String>,
    session: Option<ServerSession>,
    error: Option<Value>,
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ServerSession {
    status: Option<String>,
}

/// Run a single WebSocket dictation session.
///
/// - Reads `audio_rx` for 2048-sample PCM16LE frames and sends `audio.append`.
/// - When `stop_rx` receives `()`, sends 250 ms of zero PCM then `session.close`,
///   and continues reading server events until `session.updated(closed)` or socket close.
pub async fn run_dictation_session(
    creds: AuthCredentials,
    mut audio_rx: mpsc::Receiver<Vec<u8>>,
    mut stop_rx: mpsc::Receiver<()>,
    event_tx: mpsc::UnboundedSender<SttEvent>,
) {
    if let Err(e) = run_dictation_session_inner(creds, &mut audio_rx, &mut stop_rx, &event_tx).await
    {
        let _ = event_tx.send(SttEvent::Error(format!("{e:#}")));
    }
}

async fn run_dictation_session_inner(
    creds: AuthCredentials,
    audio_rx: &mut mpsc::Receiver<Vec<u8>>,
    stop_rx: &mut mpsc::Receiver<()>,
    event_tx: &mpsc::UnboundedSender<SttEvent>,
) -> Result<()> {
    // tokio-tungstenite 0.26 has no default CryptoProvider; install one before the TLS handshake.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut req = DICTATION_WS_URL
        .into_client_request()
        .context("invalid dictation WebSocket URL")?;
    let headers = req.headers_mut();
    headers.insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static("chatgpt-dictation, codex-desktop"),
    );
    headers.insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", creds.access_token))
            .context("invalid access token header")?,
    );
    headers.insert(
        "ChatGPT-Account-Id",
        HeaderValue::from_str(&creds.account_id).context("invalid account_id header")?,
    );
    headers.insert("originator", HeaderValue::from_static("Codex Desktop"));
    headers.insert("User-Agent", HeaderValue::from_static(USER_AGENT));
    headers.insert("Accept-Language", HeaderValue::from_static("en-US"));

    let (ws_stream, _resp) = connect_async(req)
        .await
        .context("failed to connect to dictation WebSocket")?;
    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    let start_msg = SessionStartMessage::new(
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    let start_json = serde_json::to_string(&start_msg)?;
    ws_tx
        .send(Message::Text(start_json.into()))
        .await
        .context("failed to send session.start")?;

    let mut transcript = TranscriptState::default();
    let mut closing = false;

    loop {
        tokio::select! {
            maybe_frame = audio_rx.recv(), if !closing => {
                match maybe_frame {
                    Some(bytes) => {
                        let msg = AudioAppendMessage::from_pcm_bytes(&bytes);
                        let json = serde_json::to_string(&msg)?;
                        if ws_tx.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        // Audio channel closed without explicit stop; send close sequence.
                        closing = true;
                        let _ = send_close_sequence(&mut ws_tx).await;
                    }
                }
            }
            maybe_stop = stop_rx.recv(), if !closing => {
                if maybe_stop.is_some() {
                    closing = true;
                    let _ = send_close_sequence(&mut ws_tx).await;
                }
            }
            maybe_msg = ws_rx.next() => {
                match maybe_msg {
                    Some(Ok(Message::Text(txt))) => {
                        match serde_json::from_str::<ServerEnvelope>(&txt) {
                            Ok(env) => match env.msg_type.as_str() {
                                "transcript.segment" => {
                                    let uid = env.utterance_id.as_deref().unwrap_or("");
                                    let rev = env.revision.unwrap_or(0);
                                    let text = env.text.as_deref().unwrap_or("");
                                    transcript.apply_segment(uid, rev, text);
                                    let _ = event_tx.send(SttEvent::TranscriptUpdated {
                                        full_text: transcript.full_text(),
                                    });
                                }
                                "transcript.final" => {
                                    let uid = env.utterance_id.as_deref().unwrap_or("");
                                    let text = env.text.as_deref().unwrap_or("");
                                    transcript.apply_final(uid, text);
                                    let _ = event_tx.send(SttEvent::TranscriptUpdated {
                                        full_text: transcript.full_text(),
                                    });
                                }
                                "session.updated" => {
                                    let status = env.session.as_ref().and_then(|s| s.status.as_deref());
                                    if status == Some("closed") {
                                        let _ = ws_tx.close().await;
                                        break;
                                    }
                                }
                                "session.stop_requested" => {
                                    if !closing {
                                        closing = true;
                                        let close_json = serde_json::to_string(&SessionCloseMessage::new())?;
                                        let _ = ws_tx.send(Message::Text(close_json.into())).await;
                                    }
                                }
                                "transcript.failed" | "session.error" => {
                                    let detail = extract_error_detail(&env);
                                    let _ = event_tx.send(SttEvent::Error(detail));
                                    let _ = ws_tx.close().await;
                                    return Ok(());
                                }
                                "speech.started" | "speech.stopped" | "audio.frame_processed" => {}
                                _ => {}
                            },
                            Err(_) => {}
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        if !closing {
                            return Err(anyhow::anyhow!("WebSocket error: {e}"));
                        }
                        break;
                    }
                }
            }
        }
    }

    let final_text = transcript.full_text();
    let _ = event_tx.send(SttEvent::Finished { final_text });
    Ok(())
}

async fn send_close_sequence<S>(ws_tx: &mut S) -> Result<()>
where
    S: SinkExt<Message> + Unpin,
    S::Error: std::error::Error + Send + Sync + 'static,
{
    let zero_pcm = vec![0u8; ZERO_PCM_250MS_BYTES];
    let pad_msg = AudioAppendMessage::from_pcm_bytes(&zero_pcm);
    let pad_json = serde_json::to_string(&pad_msg)?;
    ws_tx.send(Message::Text(pad_json.into())).await?;

    let close_json = serde_json::to_string(&SessionCloseMessage::new())?;
    ws_tx.send(Message::Text(close_json.into())).await?;
    Ok(())
}

fn extract_error_detail(env: &ServerEnvelope) -> String {
    if let Some(msg) = &env.message {
        return msg.clone();
    }
    if let Some(err) = &env.error {
        if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
            return msg.to_string();
        }
        return err.to_string();
    }
    env.msg_type.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_start_json_shape_matches_spec() {
        let msg = SessionStartMessage::new(
            "11111111-1111-4111-8111-111111111111".to_string(),
            "22222222-2222-4222-8222-222222222222".to_string(),
        );
        let json = serde_json::to_string(&msg).unwrap();
        let expected = r#"{"type":"session.start","dictation_session_id":"11111111-1111-4111-8111-111111111111","attempt_id":"22222222-2222-4222-8222-222222222222","client_capabilities":["server_stop_requested"],"config":{"input_audio_format":"pcm16","sample_rate_hz":48000,"num_channels":1,"max_buffer_size_bytes":4194304,"max_utterance_duration_ms":30000,"session_ttl_ms":300000,"provider_mode":"streaming_sse","transcript_delivery_mode":"segment","vad":{"type":"server_vad","threshold":0.5,"prefix_padding_ms":300,"silence_duration_ms":500}}}"#;
        assert_eq!(json, expected);
    }

    #[test]
    fn audio_append_base64_message_shape() {
        let pcm = vec![0x01u8, 0x02, 0x03, 0x04];
        let msg = AudioAppendMessage::from_pcm_bytes(&pcm);
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(json, r#"{"type":"audio.append","audio":"AQIDBA=="}"#);
    }

    #[test]
    fn transcript_revision_and_diff_logic() {
        let mut state = TranscriptState::default();
        let mut typed = String::new();

        state.apply_segment("u1", 1, "hello wrld");
        let t1 = state.full_text();
        let d1 = compute_text_diff(&typed, &t1);
        assert_eq!(
            d1,
            TextDiff {
                backspaces: 0,
                insert: "hello wrld".to_string()
            }
        );
        typed = t1;

        // Revision 2 fixes "wrld" -> "world"
        state.apply_segment("u1", 2, "hello world");
        let t2 = state.full_text();
        let d2 = compute_text_diff(&typed, &t2);
        assert_eq!(
            d2,
            TextDiff {
                backspaces: 3,
                insert: "orld".to_string()
            }
        );
        typed = t2;

        // Finalize utterance 1 and start utterance 2
        state.apply_final("u1", "hello world");
        state.apply_segment("u2", 1, "today");
        let t3 = state.full_text();
        let d3 = compute_text_diff(&typed, &t3);
        assert_eq!(
            d3,
            TextDiff {
                backspaces: 0,
                insert: " today".to_string()
            }
        );
    }

    #[test]
    fn auth_json_expiration_check() {
        let payload_expired = URL_SAFE_NO_PAD.encode(r#"{"exp":1000}"#);
        let jwt_expired = format!("aaa.{payload_expired}.bbb");
        let json_expired = format!(
            r#"{{"tokens":{{"access_token":"{jwt_expired}","account_id":"acct_123"}}}}"#
        );
        assert!(parse_and_validate_auth_json(&json_expired, 2000).is_err());

        let payload_valid = URL_SAFE_NO_PAD.encode(r#"{"exp":3000}"#);
        let jwt_valid = format!("aaa.{payload_valid}.bbb");
        let json_valid = format!(
            r#"{{"tokens":{{"access_token":"{jwt_valid}","account_id":"acct_123"}}}}"#
        );
        let creds = parse_and_validate_auth_json(&json_valid, 2000).unwrap();
        assert_eq!(creds.account_id, "acct_123");
    }
}
