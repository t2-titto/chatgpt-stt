# Overview (imported)

> Exported from Thoughts Engineering · revision 2

## 1.1 · Overview `F1`

*Status: idea*

Speech-to-text through the same endpoints the official ChatGPT/Codex desktop
app (26.1204.51411) uses, driven from a script.

Two paths, both verified against the live service:

| path | transport | what the app uses it for |
|---|---|---|
| `stream` | `wss://chatgpt.com/backend-api/dictation/stream?dictation_surface=composer&client_type=desktop` | normal dictation: live PCM16 frames, partial transcripts |
| `batch` | `POST https://chatgpt.com/backend-api/transcribe` | recovery/fallback: one webm/opus upload |

Auth is the app's own OAuth token from `~/.codex/auth.json`
(`tokens.access_token` + `tokens.account_id`); no cookies are needed.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.2 · Install `F2`

*Status: idea*

Install or update with one command:

```bash
curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash
```

Re-running the same command checks for updates, pulls if a newer version is
available, verifies the virtual environment, and runs `--selftest`. Useful flags:

```bash
# Check status without modifying anything
curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash -s -- --check

# Uninstall
curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash -s -- --uninstall
```

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.3 · Usage `F3`

*Status: idea*

```bash
# a file (any format ffmpeg reads)
python3 chatgpt_stt.py memo.m4a
python3 chatgpt_stt.py memo.m4a --json
python3 chatgpt_stt.py memo.m4a --language en
python3 chatgpt_stt.py memo.m4a --mode batch      # faster for long files

# live audio, still being recorded: raw s16le / 48 kHz / mono on stdin
parec --format=s16le --rate=48000 --channels=1 | python3 chatgpt_stt.py --live
# stop cleanly from another shell: pkill -INT parec   (EOF finalizes the stream)

# stdin file
ffmpeg -i in.mp4 -f s16le -ar 48000 -ac 1 - | python3 chatgpt_stt.py --live
```

`--live` prints partial segments to stderr as the server emits them and the
final text to stdout when the pipe closes. Streaming is paced like a real
microphone for file input; live input is already real-time.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.4 · Protocol (stream) `F4`

*Status: idea*

Request headers, exactly as captured from this client and matching the app:

```
GET /backend-api/dictation/stream?dictation_surface=composer&client_type=desktop HTTP/1.1
Host: chatgpt.com
Accept-Language: en-US
Authorization: Bearer <oauth>
ChatGPT-Account-Id: <id>
originator: Codex Desktop
User-Agent: Codex Desktop/26.1204.51411 (X11; Linux; x64)
Sec-WebSocket-Version: 13
Sec-WebSocket-Key: <random>
Connection: Upgrade
Upgrade: websocket
Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits
Sec-WebSocket-Protocol: chatgpt-dictation, codex-desktop
```

Messages: `session.start` (PCM16, `sample_rate_hz` 48000, mono, server VAD
threshold .5 / prefix 300 ms / silence 500 ms, `provider_mode: streaming_sse`,
`transcript_delivery_mode: segment`) → `audio.append` with base64 PCM16 every
2048 samples (~42.7 ms) → 250 ms silence → `session.close`.
Events: `speech.started/stopped`, `transcript.segment` (revisions),
`transcript.final`, `session.updated` (`status: closed`), optional
`asset.ready`, `session.stop_requested`, `session.error`.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.5 · Limits (from the app's own code, not guessed) `F5`

*Status: idea*

- `max_utterance_duration_ms`: 30 s per utterance; longer speech is split by
  server VAD into multiple utterances.
- `session_ttl_ms`: 5 min per WebSocket session; the app opens new segments
  (`canSplit`) to keep dictating past that.
- `max_buffer_size_bytes`: 4 MiB of audio per session.
- Attached audio-file dictation: the app gives up above `600000 ms` (10 min)
  and falls back to microphone dictation.
- There is a server-side transcription quota: the app's recovery UI has
  `rateLimit — Transcription limit reached`. The number is not published and
  no `x-ratelimit-*` headers come back from these endpoints.
- No stress testing was run: ~10 short stream sessions and ~6 batch calls in
  total, all 200, no 429.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.6 · Ban risk `F6`

*Status: idea*

Structurally the requests are the app's: same account and OAuth token, same
path/query, same originator and UA, same subprotocols and header order, same
JSON schema and frame cadence. The residual differences are below HTTP:

- stream: Python-OpenSSL TLS instead of Electron's Node TLS (HTTP values and
  order match; JA3/JA4 does not).
- batch: curl_cffi's BoringSSL with the Chrome 150 profile vs Chromium 158
  (same family, not byte-identical), plus curl's implicit `content-length`.
- The endpoints are undocumented and can change or be gated at any time.

Practical risk is rate limiting, not a ban, if usage stays human-paced. Keep
one session at a time, don't loop, don't parallelise, don't share the token.
Using an unofficial client is a terms-of-service grey area; no guarantee.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.7 · Files `F7`

*Status: idea*

- `chatgpt_stt.py` — CLI and importable module (`transcribe(path, mode=...)`).
- `captures/replay-headers.txt` — sanitized live captures of both requests.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.8 · Notes `F8`

*Status: idea*

- Token refresh is single-use: never run a second refresher; let the app or
  Codex CLI refresh `~/.codex/auth.json`, this script only reads it.
- `--mode auto` streams first and falls back to batch (the app's behaviour).
- `--selftest` runs the offline checks.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.9 · Tech `F9`

*Status: idea*

- Python

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

## 1.10 · Code layout `F10`

*Status: idea*

Top-level folders of the repository.

_Draft outline imported from https://github.com/t2-titto/chatgpt-stt. Check it against the code before relying on it._

### 1.10.1 · captures/ `F11`

*Status: idea*

1 entries.

### 1.10.2 · gnome-extension/ `F12`

*Status: idea*

3 entries.

