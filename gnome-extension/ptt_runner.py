#!/usr/bin/env python3
"""Record from the default PulseAudio/PipeWire source until SIGUSR1, then transcribe.

Signals:
  SIGUSR1: stop recording gracefully and transcribe captured audio.
  SIGTERM / SIGINT: cancel immediately, clean up child processes, and exit.
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
STOP = threading.Event()
CANCEL = threading.Event()
DEFAULT_MAX_RECORD_SECONDS = 120


def _max_record_seconds() -> int:
    raw = os.environ.get("CHATGPT_STT_MAX_RECORD_SECONDS", "").strip()
    if raw.isdigit() and int(raw) > 0:
        return min(int(raw), 300)
    return DEFAULT_MAX_RECORD_SECONDS


def _request_stop(_signum: int, _frame: object) -> None:
    STOP.set()


def _request_cancel(_signum: int, _frame: object) -> None:
    CANCEL.set()
    STOP.set()


def _drain_stream(stream, chunks: list[str]) -> None:
    try:
        for line in iter(stream.readline, ""):
            chunks.append(line)
    except Exception:
        pass
    finally:
        try:
            stream.close()
        except Exception:
            pass


def _reap_process(proc: subprocess.Popen | None, sig: int = signal.SIGTERM, timeout: float = 3.0) -> None:
    if proc is None:
        return
    if proc.poll() is None:
        try:
            proc.send_signal(sig)
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=timeout)
            return
        except subprocess.TimeoutExpired:
            pass
    if proc.poll() is None:
        try:
            proc.terminate()
            proc.wait(timeout=1.5)
            return
        except (ProcessLookupError, subprocess.TimeoutExpired):
            pass
    if proc.poll() is None:
        try:
            proc.kill()
        except ProcessLookupError:
            pass
    try:
        proc.wait(timeout=2.0)
    except Exception:
        pass


def main() -> int:
    signal.signal(signal.SIGUSR1, _request_stop)
    signal.signal(signal.SIGTERM, _request_cancel)
    signal.signal(signal.SIGINT, _request_cancel)

    parec_exe = shutil.which("parec") or "/usr/bin/parec"
    recorder: subprocess.Popen | None = None
    transcriber: subprocess.Popen | None = None

    rec_err_chunks: list[str] = []
    tr_out_chunks: list[str] = []
    tr_err_chunks: list[str] = []
    drain_threads: list[threading.Thread] = []

    try:
        try:
            recorder = subprocess.Popen(
                [parec_exe, "--latency-msec=40", "--format=s16le", "--rate=48000", "--channels=1"],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                bufsize=0,
            )
        except OSError as exc:
            print(json.dumps({"error": f"Could not start microphone capture: {exc}"}))
            return 1

        assert recorder.stdout is not None
        assert recorder.stderr is not None

        venv_py = ROOT / ".venv" / "bin" / "python"
        python_exe = str(venv_py) if venv_py.exists() else sys.executable

        try:
            transcriber = subprocess.Popen(
                [python_exe, str(ROOT / "chatgpt_stt.py"), "--live", "--mode", "stream", "--json"],
                stdin=recorder.stdout,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                bufsize=1,
            )
        except OSError as exc:
            print(json.dumps({"error": f"Could not start the transcriber: {exc}"}))
            return 1
        finally:
            recorder.stdout.close()

        assert transcriber.stdout is not None
        assert transcriber.stderr is not None

        rec_err_text = os.fdopen(recorder.stderr.fileno(), "r", encoding="utf-8", errors="replace", closefd=False)
        for stream, buf in (
            (rec_err_text, rec_err_chunks),
            (transcriber.stdout, tr_out_chunks),
            (transcriber.stderr, tr_err_chunks),
        ):
            t = threading.Thread(target=_drain_stream, args=(stream, buf), daemon=True)
            t.start()
            drain_threads.append(t)

        max_seconds = _max_record_seconds()
        deadline = time.monotonic() + max_seconds
        while not STOP.is_set():
            if transcriber.poll() is not None or recorder.poll() is not None:
                break
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            STOP.wait(min(remaining, 0.1))

        if CANCEL.is_set():
            _reap_process(recorder, signal.SIGTERM, timeout=2.0)
            _reap_process(transcriber, signal.SIGTERM, timeout=2.0)
            print(json.dumps({"cancelled": True}))
            return 0

        limit_reached = (not STOP.is_set()) and (time.monotonic() >= deadline)
        _reap_process(recorder, signal.SIGINT, timeout=6.0)

        trans_deadline = time.monotonic() + 75.0
        while transcriber.poll() is None:
            if CANCEL.is_set():
                _reap_process(transcriber, signal.SIGTERM, timeout=2.0)
                print(json.dumps({"cancelled": True}))
                return 0
            remaining = trans_deadline - time.monotonic()
            if remaining <= 0:
                _reap_process(transcriber, signal.SIGKILL, timeout=2.0)
                print(json.dumps({"error": "Transcription timed out. Try again with a shorter dictation."}))
                return 1
            CANCEL.wait(min(remaining, 0.1))

        for t in drain_threads:
            t.join(timeout=2.0)

        if transcriber.returncode != 0:
            detail = "".join(tr_err_chunks).strip().splitlines()
            if not detail:
                detail = "".join(rec_err_chunks).strip().splitlines()
            message = detail[-1][:240] if detail else f"transcriber exited {transcriber.returncode}"
            print(json.dumps({"error": message}))
            return 1

        stdout = "".join(tr_out_chunks)
        try:
            result = json.loads(stdout)
        except json.JSONDecodeError:
            print(json.dumps({"error": "Transcriber returned an unreadable response."}))
            return 1

        result["recording_limit_reached"] = limit_reached
        print(json.dumps(result, ensure_ascii=False))
        return 0
    except Exception as exc:
        print(json.dumps({"error": f"Dictation failed: {type(exc).__name__}: {exc}"}))
        return 1
    finally:
        _reap_process(recorder, signal.SIGTERM, timeout=2.0)
        _reap_process(transcriber, signal.SIGTERM, timeout=2.0)


if __name__ == "__main__":
    raise SystemExit(main())
