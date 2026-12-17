#!/usr/bin/env python3
"""Record from the default PulseAudio/PipeWire source until SIGUSR1, then transcribe."""

from __future__ import annotations

import json
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
STOP = threading.Event()
MAX_RECORD_SECONDS = 240


def _request_stop(_signum: int, _frame: object) -> None:
    STOP.set()


def main() -> int:
    signal.signal(signal.SIGUSR1, _request_stop)
    signal.signal(signal.SIGTERM, _request_stop)

    try:
        recorder = subprocess.Popen(
            ["/usr/bin/parec", "--format=s16le", "--rate=48000", "--channels=1"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
    except OSError as exc:
        print(json.dumps({"error": f"Could not start microphone capture: {exc}"}))
        return 1

    assert recorder.stdout is not None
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
        recorder.send_signal(signal.SIGINT)
        recorder.wait(timeout=5)
        print(json.dumps({"error": f"Could not start the transcriber: {exc}"}))
        return 1
    finally:
        recorder.stdout.close()

    deadline = time.monotonic() + MAX_RECORD_SECONDS
    try:
        while not STOP.is_set():
            if transcriber.poll() is not None or recorder.poll() is not None:
                break
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            STOP.wait(min(remaining, 0.1))
        stopped = STOP.is_set()
        limit_reached = not stopped and time.monotonic() >= deadline
        if recorder.poll() is None:
            recorder.send_signal(signal.SIGINT)
        try:
            recorder.wait(timeout=6)
        except subprocess.TimeoutExpired:
            recorder.terminate()
            recorder.wait(timeout=2)
        stdout, stderr = transcriber.communicate(timeout=75)
    except subprocess.TimeoutExpired:
        transcriber.kill()
        transcriber.communicate()
        print(json.dumps({"error": "Transcription timed out. Try again with a shorter dictation."}))
        return 1
    except Exception as exc:
        if recorder.poll() is None:
            recorder.terminate()
        if transcriber.poll() is None:
            transcriber.terminate()
        print(json.dumps({"error": f"Dictation failed: {type(exc).__name__}: {exc}"}))
        return 1

    if transcriber.returncode != 0:
        detail = (stderr or "").strip().splitlines()
        message = detail[-1][:240] if detail else f"transcriber exited {transcriber.returncode}"
        print(json.dumps({"error": message}))
        return 1

    try:
        result = json.loads(stdout)
    except json.JSONDecodeError:
        print(json.dumps({"error": "Transcriber returned an unreadable response."}))
        return 1

    result["recording_limit_reached"] = limit_reached
    print(json.dumps(result, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
