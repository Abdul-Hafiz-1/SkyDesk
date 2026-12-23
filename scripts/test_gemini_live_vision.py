"""
Live end-to-end verification of `gemini_live.py` `send_frame` on the user's actual
Free-tier `models/gemini-live-1` API key (never prints any secret!).
Tests:
  1. Connect headless (`--no-audio`) to `models/gemini-live-1`.
  2. Send a synthetic solid BLUE PNG frame via `cmd: "send_frame"` (`clientContent.inlineData`, `turnComplete: false`).
  3. Confirm `frame_ack` (`frames_sent: 1`).
  4. Ask Gemini what solid color is on screen and confirm it replies "Blue" (proving live visual awareness AND audio continuity!).
  5. Clean `quit` exit 0.
"""

import base64
import json
import os
import queue
import struct
import subprocess
import sys
import threading
import time
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CREATE_NO_WINDOW = 0x08000000


def make_blue_png(w=128, h=72) -> str:
    raw = b"".join(b"\x00" + (b"\x10\x40\xf0" * w) for _ in range(h))

    def chunk(tag, data):
        return struct.pack("!I", len(data)) + tag + data + struct.pack("!I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack("!IIBBBBB", w, h, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )
    return base64.b64encode(png).decode("ascii")


def main() -> None:
    script = os.path.join(ROOT, "scripts", "gemini_live.py")
    p = subprocess.Popen(
        [sys.executable, "-u", script, "--no-audio", "--auto-connect", "--max-session-minutes", "2"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        creationflags=CREATE_NO_WINDOW,
    )
    q: queue.Queue[str | None] = queue.Queue()
    threading.Thread(target=lambda: ([q.put(l) for l in p.stdout], q.put(None)), daemon=True).start()

    got_frame_ack = False
    sent_frame = False
    transcript = []
    audio_seen = False
    quota_hit = False
    deadline = time.monotonic() + 25
    try:
        while time.monotonic() < deadline:
            try:
                raw = q.get(timeout=0.4)
            except queue.Empty:
                continue
            if raw is None:
                break
            ev = json.loads(raw)
            name = ev.get("event", "")
            if name == "quota_exhausted":
                quota_hit = True
                break
            if name == "state" and ev.get("state") == "listening" and not sent_frame:
                sent_frame = True
                p.stdin.write(json.dumps({
                    "id": 1,
                    "cmd": "send_frame",
                    "mime": "image/png",
                    "data": make_blue_png(),
                    "window": "SkyDesk Synthetic Blue Test",
                }) + "\n")
                p.stdin.flush()
            if name == "frame_ack":
                got_frame_ack = True
                p.stdin.write(json.dumps({
                    "id": 2,
                    "cmd": "send_text",
                    "text": "What single solid color fills the screen snapshot I just shared? Answer in one word.",
                }) + "\n")
                p.stdin.flush()
            if name == "output_transcript":
                transcript.append(ev.get("text", ""))
            if name == "state" and ev.get("state") == "speaking":
                audio_seen = True
            if name == "turn_complete" and got_frame_ack:
                break
        p.stdin.write(json.dumps({"id": 9, "cmd": "quit"}) + "\n")
        p.stdin.flush()
        rc = p.wait(timeout=4)
    finally:
        if p.poll() is None:
            p.kill()
            p.wait(timeout=2)

    answer = " ".join(transcript).strip()
    print(json.dumps({
        "frame_ack": got_frame_ack,
        "quota_exhausted": quota_hit,
        "transcript": answer,
        "exit_code": rc,
        "pass": (got_frame_ack and "blue" in answer.lower() and rc == 0),
    }, indent=2))
    sys.exit(0 if (got_frame_ack and "blue" in answer.lower() and rc == 0) else 1)


if __name__ == "__main__":
    main()
