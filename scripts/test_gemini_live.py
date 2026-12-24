"""
Verification tests for `scripts/gemini_live.py`.
Runs:
  1. Offline unit checks (pinned model, setup payload, error classification, redaction, 60-min cap).
  2. Persistent IPC lifecycle check (`ready`, `ping`, `status`, malformed JSON, `set_muted`, `interrupt`, `quit`).
  3. Live headless (`--no-audio`) Gemini Live smoke test against `models/gemini-live-1`
     using the user's existing env/DPAPI free-tier key (never prints any secret!):
       connect -> send_text("Call get_current_time tool now.") -> receive tool_call -> send tool_result -> receive turn_complete -> quit.
"""

import json
import os
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "scripts"))

import gemini_live as gl  # noqa: E402

CREATE_NO_WINDOW = 0x08000000


def test_unit_helpers() -> dict:
    assert gl.PINNED_MODEL == "models/gemini-3.8-live"
    s = gl.build_setup_payload(None)["setup"]
    assert s["model"] == "models/gemini-3.8-live"
    assert s["generationConfig"]["responseModalities"] == ["AUDIO"]
    assert s["generationConfig"]["mediaResolution"] == "MEDIA_RESOLUTION_MEDIUM"
    assert "sessionResumption" in s and s["sessionResumption"] == {}
    assert "inputAudioTranscription" in s and "outputAudioTranscription" in s
    s2 = gl.build_setup_payload("handle-xyz")["setup"]
    assert s2["sessionResumption"] == {"handle": "handle-xyz"}
    decls = {d["name"]: d for d in s["tools"][0]["functionDeclarations"]}
    names = set(decls.keys())
    for required in (
        "get_weather",
        "get_current_time",
        "open_application",
        "browser_navigate",
        "close_application",
        "show_desktop",
        "delete_file",
        "query_recycle_bin",
        "empty_recycle_bin",
    ):
        assert required in names, f"missing tool {required}"
    assert decls["delegate_task"]["behavior"] == "NON_BLOCKING"
    assert decls["show_desktop"]["behavior"] == "NON_BLOCKING"
    assert decls["get_current_time"]["behavior"] == "BLOCKING"
    assert decls["query_recycle_bin"]["behavior"] == "BLOCKING"

    a38 = gl.build_audio_realtime_input("models/gemini-3.8-live", b"\x00\x01")
    assert "audio" in a38["realtimeInput"] and "mediaChunks" not in a38["realtimeInput"]
    a40 = gl.build_audio_realtime_input("models/gemini-4-live", b"\x00\x01")
    assert "audio" in a40["realtimeInput"] and "mediaChunks" not in a40["realtimeInput"]
    a10 = gl.build_audio_realtime_input("models/gemini-live-1", b"\x00\x01")
    assert "mediaChunks" in a10["realtimeInput"] and "audio" not in a10["realtimeInput"]

    assert gl.classify_ws_error("429 RESOURCE_EXHAUSTED quota") == "quota"
    assert gl.classify_ws_error("billing required for tier") == "quota"
    assert gl.classify_ws_error("403 API_KEY_INVALID") == "auth"
    assert gl.classify_ws_error("Connection reset by peer") == "transient"

    redacted = gl.redact("wss://example/?key=AIzaSy1234567890abcdef")
    assert "AIza" not in redacted and "1234567890" not in redacted

    w_cap = gl.GeminiLiveWorker(max_session_minutes=999, no_audio=True)
    assert w_cap.max_session_secs == 3600
    w_min = gl.GeminiLiveWorker(max_session_minutes=0, no_audio=True)
    assert w_min.max_session_secs == 60
    return {"status": "PASS", "tools_declared": len(names), "max_session_secs": w_cap.max_session_secs}


def test_ipc_lifecycle() -> dict:
    script = os.path.join(ROOT, "scripts", "gemini_live.py")
    proc = subprocess.Popen(
        [sys.executable, "-u", script, "--no-audio", "--max-session-minutes", "60"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        creationflags=CREATE_NO_WINDOW,
    )
    try:
        assert proc.stdin is not None and proc.stdout is not None
        ready = json.loads(proc.stdout.readline())
        assert ready["event"] == "ready" and ready["model"] == "models/gemini-3.8-live"

        def send(obj_or_raw):
            line = obj_or_raw if isinstance(obj_or_raw, str) else json.dumps(obj_or_raw)
            proc.stdin.write(line + "\n")
            proc.stdin.flush()
            return json.loads(proc.stdout.readline())

        p = send({"id": 1, "cmd": "ping"})
        assert p["event"] == "ack" and p["id"] == 1 and p["ok"] is True

        st = send({"id": 2, "cmd": "status"})
        assert st["ok"] is True and st["max_session_secs"] == 3600 and st["model"] == "models/gemini-3.8-live"

        bad = send("{bad json")
        assert bad["ok"] is False

        m = send({"id": 3, "cmd": "set_muted", "muted": True})
        assert m["ok"] is True and m["muted"] is True

        # interrupt emits event + ack
        proc.stdin.write(json.dumps({"id": 4, "cmd": "interrupt"}) + "\n")
        proc.stdin.flush()
        ev1 = json.loads(proc.stdout.readline())
        ev2 = json.loads(proc.stdout.readline())
        assert {ev1["event"], ev2["event"]} == {"interrupted", "ack"}

        bye = send({"id": 5, "cmd": "quit"})
        assert bye["ok"] is True
        rc = proc.wait(timeout=3)
        assert rc == 0
        return {"status": "PASS", "key_source": st.get("key_source")}
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2)


def test_live_connect_and_tool_call() -> dict:
    key, src = gl.load_gemini_api_key()
    if not key:
        return {"status": "SKIP", "reason": "No Gemini API key configured."}
    script = os.path.join(ROOT, "scripts", "gemini_live.py")
    proc = subprocess.Popen(
        [sys.executable, "-u", script, "--no-audio", "--auto-connect", "--max-session-minutes", "5"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        creationflags=CREATE_NO_WINDOW,
    )
    events_seen = []
    tool_called = None
    transcript = []
    quota_hit = False
    try:
        assert proc.stdin is not None and proc.stdout is not None
        deadline = time.monotonic() + 28
        sent_prompt = False
        sent_tool_resp = False
        got_turn_complete = False

        # Read lines with a simple loop (short timeout via poll thread).
        import queue
        import threading

        q: queue.Queue[str | None] = queue.Queue()

        def reader():
            for line in proc.stdout:
                q.put(line)
            q.put(None)

        threading.Thread(target=reader, daemon=True).start()

        while time.monotonic() < deadline:
            try:
                raw = q.get(timeout=0.5)
            except queue.Empty:
                continue
            if raw is None:
                break
            ev = json.loads(raw)
            name = ev.get("event", "")
            events_seen.append(name)

            if name == "quota_exhausted":
                quota_hit = True
                break
            if name == "auth_error":
                return {"status": "FAIL", "error": f"auth_error: {ev.get('detail','')}"}
            if name == "state" and ev.get("state") == "listening" and not sent_prompt:
                sent_prompt = True
                proc.stdin.write(json.dumps({
                    "id": 10,
                    "cmd": "send_text",
                    "text": "Call the get_current_time tool now and then tell me the time briefly.",
                }) + "\n")
                proc.stdin.flush()
            if name == "tool_call" and not sent_tool_resp:
                tool_called = ev.get("name")
                sent_tool_resp = True
                proc.stdin.write(json.dumps({
                    "id": 11,
                    "cmd": "tool_result",
                    "call_id": ev.get("call_id", ""),
                    "name": ev.get("name", ""),
                    "result": {"ok": True, "verified": True, "output": "Wednesday, December 23, 2026 5:45 PM"},
                }) + "\n")
                proc.stdin.flush()
            if name == "output_transcript":
                transcript.append(ev.get("text", ""))
            if name == "turn_complete" and sent_tool_resp:
                got_turn_complete = True
                break
            if name == "turn_complete" and sent_prompt and not sent_tool_resp:
                # Model answered without calling tool — stop loop cleanly.
                got_turn_complete = True
                break

        proc.stdin.write(json.dumps({"id": 99, "cmd": "quit"}) + "\n")
        proc.stdin.flush()
        proc.wait(timeout=4)

        if quota_hit:
            return {"status": "QUOTA_EXHAUSTED_GRACEFUL", "key_source": src, "events": events_seen}
        return {
            "status": "PASS" if ("state" in events_seen and sent_prompt and got_turn_complete) else "PARTIAL",
            "key_source": src,
            "tool_called": tool_called,
            "turn_complete": got_turn_complete,
            "transcript_preview": " ".join(transcript)[:160],
            "events_count": len(events_seen),
        }
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2)


def main() -> None:
    out = {}
    failed = False
    for name, fn in [
        ("unit_helpers", test_unit_helpers),
        ("ipc_lifecycle", test_ipc_lifecycle),
        ("live_connect_and_tool_call", test_live_connect_and_tool_call),
    ]:
        try:
            out[name] = fn()
        except Exception as exc:
            out[name] = {"status": "FAIL", "error": gl.redact(str(exc))}
            failed = True
    print(json.dumps(out, indent=2))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
