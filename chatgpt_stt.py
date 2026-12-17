#!/usr/bin/env python3
"""ChatGPT desktop dictation, off-protocol.

Duplicates the speech-to-text path used by the official ChatGPT/Codex desktop
app (26.1204.51411) so it can be driven from a script.

Primary path (what the app actually does):
    wss://chatgpt.com/backend-api/dictation/stream
        ?dictation_surface=composer&client_type=desktop
    subprotocols: chatgpt-dictation, codex-desktop
    auth headers: Authorization / ChatGPT-Account-Id / originator / User-Agent
    JSON session.start -> base64 PCM16 "audio.append" frames -> session.close

Fallback path (the app's recovery route):
    POST https://chatgpt.com/backend-api/transcribe
    multipart file (webm/opus) + language, X-OpenAI-Attach-Auth: 1

Auth is read from ~/.codex/auth.json (same OAuth account the app uses).
Run with --selftest for the offline check.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
import wave
from pathlib import Path

APP_VERSION = "26.1204.51411"
ORIGINATOR = "Codex Desktop"
USER_AGENT = f"{ORIGINATOR}/{APP_VERSION} (X11; Linux; x64)"
API_BASE = "https://chatgpt.com/backend-api"
AUTH_FILE = Path(os.path.expanduser("~/.codex/auth.json"))
CHROME_MAJOR = "158"  # Electron Chromium in ChatGPT 26.1204.51411
CHROME_IMPERSONATE = "chrome150"  # closest curl_cffi profile to Chromium 158
STREAM_RATE = 48000  # app sends AudioContext sampleRate, 48 kHz on this box


# --------------------------------------------------------------------------- auth

def _token_expiry(token: str) -> float | None:
    try:
        payload = token.split(".")[1]
        payload += "=" * (-len(payload) % 4)
        return float(json.loads(base64.urlsafe_b64decode(payload))["exp"])
    except Exception:
        return None


def load_auth(token: str | None = None, account: str | None = None) -> tuple[str, str]:
    token = token or os.environ.get("CHATGPT_ACCESS_TOKEN")
    account = account or os.environ.get("CHATGPT_ACCOUNT_ID")
    if token and account:
        return token, account
    if not AUTH_FILE.exists():
        sys.exit(f"no auth: set CHATGPT_ACCESS_TOKEN/CHATGPT_ACCOUNT_ID or provide {AUTH_FILE}")
    data = json.loads(AUTH_FILE.read_text())
    tokens = data.get("tokens") or {}
    token = token or tokens.get("access_token")
    account = account or tokens.get("account_id")
    if not token or not account:
        sys.exit(f"{AUTH_FILE} has no tokens.access_token / tokens.account_id")
    exp = _token_expiry(token)
    if exp is not None and exp < time.time():
        sys.exit("access token expired; let the ChatGPT app or Codex CLI refresh "
                 f"{AUTH_FILE} (do not run a second refresh loop)")
    return token, account


# --------------------------------------------------------------------------- audio

def _ffmpeg(*args: str) -> None:
    exe = shutil.which("ffmpeg")
    if not exe:
        sys.exit("ffmpeg is required to decode audio")
    subprocess.run([exe, "-y", "-loglevel", "error", *args], check=True)


def to_pcm16(path: str, rate: int = STREAM_RATE) -> bytes:
    """Decode anything ffmpeg knows into mono signed 16-bit little-endian PCM."""
    with tempfile.NamedTemporaryFile(suffix=".raw", delete=False) as tmp:
        raw = tmp.name
    try:
        _ffmpeg("-i", path, "-vn", "-ac", "1", "-ar", str(rate),
                "-f", "s16le", "-acodec", "pcm_s16le", raw)
        return Path(raw).read_bytes()
    finally:
        Path(raw).unlink(missing_ok=True)


def to_webm_opus(path: str) -> bytes:
    """The app's MediaRecorder output: webm/opus, mono."""
    with tempfile.NamedTemporaryFile(suffix=".webm", delete=False) as tmp:
        out = tmp.name
    try:
        _ffmpeg("-i", path, "-vn", "-ac", "1", "-ar", "48000",
                "-c:a", "libopus", "-b:a", "64k", out)
        return Path(out).read_bytes()
    finally:
        Path(out).unlink(missing_ok=True)


# --------------------------------------------------------------------------- streaming

def session_start_config(language: str | None, rate: int, segments: bool, asset: bool) -> dict:
    cfg: dict = {}
    if language:
        cfg["language"] = language
    cfg.update({
        "input_audio_format": "pcm16",
        "sample_rate_hz": rate,
        "num_channels": 1,
        "max_buffer_size_bytes": 4194304,
        "max_utterance_duration_ms": 30000,
        "session_ttl_ms": 300000,
        "provider_mode": "streaming_sse",
        "transcript_delivery_mode": "segment" if segments else "final_only",
    })
    if asset:
        cfg["session_asset_mode"] = "session_wav"
        cfg["session_asset_delivery_mode"] = "reserved"
    cfg["vad"] = {"type": "server_vad", "threshold": 0.5,
                  "prefix_padding_ms": 300, "silence_duration_ms": 500}
    return cfg


def _reorder_headers(headers) -> None:
    """Put headers in the exact order Electron's `ws` client emits them:
    provided headers first, then the WebSocket defaults."""
    from websockets.datastructures import Headers
    order = ["host", "accept-language", "authorization", "chatgpt-account-id",
             "originator", "user-agent", "sec-websocket-version", "sec-websocket-key",
             "connection", "upgrade", "sec-websocket-extensions", "sec-websocket-protocol"]
    have = {k.lower(): (k, v) for k, v in headers.raw_items()}
    ordered = [have[name] for name in order if name in have]
    ordered += [pair for name, pair in have.items() if name not in order]
    return Headers(ordered)


def _ordered_connection_class():
    """websockets' new client builds headers in its own order; rebuild them."""
    from websockets.asyncio.client import CONNECTING, ClientConnection

    class OrderedClientConnection(ClientConnection):
        async def handshake(self, additional_headers=None, user_agent_header=None):
            async with self.send_context(expected_state=CONNECTING):
                self.request = self.protocol.connect()
                if additional_headers is not None:
                    self.request.headers.update(additional_headers)
                self.request.headers = _reorder_headers(self.request.headers)
                self.protocol.send_request(self.request)
            await asyncio.wait([self.response_rcvd, self.connection_lost_waiter],
                               return_when=asyncio.FIRST_COMPLETED)
            if self.protocol.handshake_exc is not None:
                raise self.protocol.handshake_exc

    return OrderedClientConnection


async def _stream_async(path: str | None, token: str, account: str, language: str | None,
                        surface: str, partials: bool, asset: bool,
                        live: bool = False) -> dict:
    import websockets

    pcm = None if live else to_pcm16(path, STREAM_RATE)
    sid, aid = str(uuid.uuid4()), str(uuid.uuid4())
    start = {"type": "session.start", "dictation_session_id": sid, "attempt_id": aid,
             "client_capabilities": ["server_stop_requested"],
             "config": session_start_config(language, STREAM_RATE, True, asset)}

    url = f"wss://chatgpt.com/backend-api/dictation/stream?dictation_surface={surface}&client_type=desktop"
    headers = {
        "Accept-Language": "en-US",
        "Authorization": f"Bearer {token}",
        "ChatGPT-Account-Id": account,
        "originator": ORIGINATOR,
        "User-Agent": USER_AGENT,
    }

    finals: list[str] = []
    segments: list[str] = []
    meta: dict = {"session_id": sid, "attempt_id": aid, "asset": None, "events": 0}
    closed = asyncio.Event()

    async with websockets.connect(
        url,
        subprotocols=["chatgpt-dictation", "codex-desktop"],
        additional_headers=headers,
        user_agent_header=None,
        compression="deflate",
        ping_interval=None,  # the app's ws client never initiates pings
        open_timeout=15,
        close_timeout=10,
        max_size=None,
        create_connection=_ordered_connection_class(),
    ) as ws:
        await ws.send(json.dumps(start, separators=(",", ":")))

        async def reader():
            async for raw in ws:
                if isinstance(raw, bytes):
                    continue
                meta["events"] += 1
                ev = json.loads(raw)
                kind = ev.get("type")
                if kind == "transcript.segment":
                    segments.append(ev.get("text", ""))
                    if partials:
                        print(ev.get("text", ""), file=sys.stderr, end="\r", flush=True)
                elif kind == "transcript.final":
                    finals.append(ev.get("text", ""))
                elif kind in ("transcript.failed", "session.error"):
                    raise RuntimeError(f"{kind}: {json.dumps(ev.get('error'))}")
                elif kind == "session.stop_requested":
                    await ws.send(json.dumps({"type": "session.close"}, separators=(",", ":")))
                elif kind in ("asset.ready", "asset.committed"):
                    meta["asset"] = ev.get("asset_pointer")
                elif kind == "session.updated" and ev.get("session", {}).get("status") == "closed":
                    closed.set()
                    return

        reader_task = asyncio.create_task(reader())
        try:
            frame = 2048 * 2  # 2048 samples, same block size as the app's worklet
            if live:
                # raw s16le / 48 kHz / mono on stdin; send frames as they arrive
                stdin = sys.stdin.buffer
                while True:
                    chunk = await asyncio.to_thread(stdin.read, frame)
                    if not chunk:
                        break
                    if len(chunk) % 2:
                        chunk += b"\x00"
                    await ws.send(json.dumps(
                        {"type": "audio.append", "audio": base64.b64encode(chunk).decode()},
                        separators=(",", ":")))
            else:
                started = time.monotonic()
                for i in range(0, len(pcm), frame):
                    await ws.send(json.dumps(
                        {"type": "audio.append", "audio": base64.b64encode(pcm[i:i + frame]).decode()},
                        separators=(",", ":")))
                    # pace like a live microphone (42.7 ms per 2048 samples at 48 kHz)
                    delay = (started + (i + frame) / 2 / STREAM_RATE) - time.monotonic()
                    if delay > 0:
                        await asyncio.sleep(delay)

            silence = b"\x00" * (2 * (STREAM_RATE // 4))  # 250 ms flush, as the app does
            await ws.send(json.dumps({"type": "audio.append",
                                      "audio": base64.b64encode(silence).decode()},
                                     separators=(",", ":")))
            await ws.send(json.dumps({"type": "session.close"}, separators=(",", ":")))
            await asyncio.wait_for(closed.wait(), timeout=60)
        finally:
            reader_task.cancel()
            try:
                await reader_task
            except (asyncio.CancelledError, Exception):
                pass

    if partials:
        print(file=sys.stderr)
    return {"text": " ".join(t for t in finals if t).strip(),
            "segments": [s.strip() for s in segments if s.strip()],
            "mode": "stream", **meta}


def transcribe_stream(path: str | None, token: str, account: str, language: str | None = None,
                      surface: str = "composer", partials: bool = False,
                      asset: bool = True, live: bool = False) -> dict:
    return asyncio.run(_stream_async(path, token, account, language, surface, partials, asset, live))


# --------------------------------------------------------------------------- batch

def build_multipart(audio: bytes, content_type: str, filename: str,
                    language: str | None) -> tuple[bytes, str]:
    boundary = f"----codex-transcribe-{uuid.uuid4()}"
    parts: list[bytes] = []
    parts.append(f"--{boundary}\r\n".encode())
    parts.append(f'Content-Disposition: form-data; name="file"; filename="{filename}"\r\n'.encode())
    parts.append(f"Content-Type: {content_type}\r\n\r\n".encode())
    parts.append(audio)
    parts.append(b"\r\n")
    if language:
        parts.append(f"--{boundary}\r\n".encode())
        parts.append(b'Content-Disposition: form-data; name="language"\r\n\r\n')
        parts.append(f"{language}\r\n".encode())
    parts.append(f"--{boundary}--\r\n".encode())
    return b"".join(parts), boundary


def transcribe_batch(path: str, token: str, account: str,
                     language: str | None = None) -> dict:
    audio = to_webm_opus(path)
    body, boundary = build_multipart(audio, "audio/webm", "codex.webm", language)
    headers = {
        "Authorization": f"Bearer {token}",
        "ChatGPT-Account-Id": account,
        "originator": ORIGINATOR,
        "User-Agent": USER_AGENT,
        "X-OpenAI-Attach-Auth": "1",
        "sec-ch-ua": f'"Chromium";v="{CHROME_MAJOR}"',
        "sec-ch-ua-mobile": "?0",
        "sec-ch-ua-platform": '"Linux"',
        "Accept": "*/*",
        "Accept-Encoding": "gzip, deflate, br, zstd",
        "Content-Type": f"multipart/form-data; boundary={boundary}",
    }
    url = f"{API_BASE}/transcribe"
    try:
        from curl_cffi.requests import Session  # Chromium TLS/HTTP2 fingerprint
        with Session(impersonate=CHROME_IMPERSONATE, default_headers=False) as sess:
            r = sess.post(url, headers=headers, data=body, timeout=120)
        status, text = r.status_code, r.text
    except ImportError:
        import urllib.request
        req = urllib.request.Request(url, data=body, headers=headers, method="POST")
        with urllib.request.urlopen(req, timeout=120) as resp:
            status, text = resp.status, resp.read().decode()
    if status != 200:
        raise RuntimeError(f"transcribe failed: HTTP {status}: {text[:300]}")
    data = json.loads(text)
    return {"text": data.get("text", ""), "asset": data.get("asset_pointer"),
            "asset_ttl": data.get("asset_ttl"), "mode": "batch"}


# --------------------------------------------------------------------------- cli

def transcribe(path: str | None, mode: str = "auto", language: str | None = None,
               surface: str = "composer", partials: bool = False,
               live: bool = False) -> dict:
    token, account = load_auth()
    if live and mode == "auto":
        mode = "stream"
    if mode in ("stream", "auto"):
        try:
            return transcribe_stream(path, token, account, language, surface, partials,
                                     live=live)
        except Exception as exc:
            if mode == "stream":
                raise
            print(f"stream failed ({exc}); falling back to batch", file=sys.stderr)
    if live:
        raise RuntimeError("live audio requires --mode stream")
    return transcribe_batch(path, token, account, language)


def selftest() -> None:
    cfg = session_start_config(None, STREAM_RATE, True, True)
    assert list(cfg)[:3] == ["input_audio_format", "sample_rate_hz", "num_channels"]
    assert cfg["vad"] == {"type": "server_vad", "threshold": 0.5,
                          "prefix_padding_ms": 300, "silence_duration_ms": 500}
    assert "language" not in cfg
    body, boundary = build_multipart(b"abc", "audio/webm", "codex.webm", "en")
    assert body.startswith(f"--{boundary}\r\n".encode())
    assert b'name="file"; filename="codex.webm"\r\nContent-Type: audio/webm\r\n\r\nabc\r\n' in body
    assert body.endswith(f"--{boundary}--\r\n".encode())
    assert USER_AGENT == "Codex Desktop/26.1204.51411 (X11; Linux; x64)"
    print("selftest ok")


def main() -> None:
    ap = argparse.ArgumentParser(description="ChatGPT desktop dictation over the official endpoints")
    ap.add_argument("audio", nargs="?", help="audio/video file, or - for stdin")
    ap.add_argument("--mode", choices=["auto", "stream", "batch"], default="auto")
    ap.add_argument("--language", help="BCP-47 language; omit for auto-detect")
    ap.add_argument("--surface", choices=["composer", "global"], default="composer")
    ap.add_argument("--partials", action="store_true", help="print streaming partials to stderr")
    ap.add_argument("--live", action="store_true",
                    help="stream raw s16le/48k/mono from stdin as it arrives (implies -)")
    ap.add_argument("--json", action="store_true", help="print full JSON result")
    ap.add_argument("--selftest", action="store_true")
    args = ap.parse_args()

    if args.selftest:
        selftest()
        return

    if args.live:
        if args.audio not in (None, "-"):
            ap.error("--live reads raw PCM from stdin; no file argument")
        result = transcribe(None, "stream", args.language, args.surface,
                            partials=True, live=True)
    else:
        if not args.audio:
            ap.error("audio file required (or --selftest)")
        path = args.audio
        if path == "-":
            with tempfile.NamedTemporaryFile(suffix=".bin", delete=False) as tmp:
                tmp.write(sys.stdin.buffer.read())
                path = tmp.name
        result = transcribe(path, args.mode, args.language, args.surface, args.partials)

    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(result["text"])


if __name__ == "__main__":
    main()
