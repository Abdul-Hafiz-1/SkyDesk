"""
Safe, repeatable local acceptance test suite for SkyDesk.
Runs 100% locally against controlled fixtures (NO internet, NO API quotas,
does NOT disturb the user's open desktop apps or personal browser profile).

Tests:
  1. Persistent UIA worker: PID reuse, cold vs warm timing, malformed JSON recovery, graceful quit.
  2. TTS worker protocol: READY:<backend>, PING->PONG, STATUS, unknown cmd ERROR, graceful QUIT.
  3. CDP browser automation against isolated headless Microsoft Edge + local HTML fixture:
     navigate -> inspect -> fill -> click -> verify DOM state & title.
"""

import http.server
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPTS = os.path.join(ROOT, "scripts")
FIXTURES = os.path.join(ROOT, "tests", "fixtures")
CREATE_NO_WINDOW = 0x08000000


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def test_persistent_uia() -> dict:
    script = os.path.join(SCRIPTS, "uia_bridge.py")
    proc = subprocess.Popen(
        [sys.executable, "-u", script],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        creationflags=CREATE_NO_WINDOW,
    )
    try:
        def send(line: str) -> tuple[dict, float]:
            t0 = time.perf_counter()
            assert proc.stdin is not None and proc.stdout is not None
            proc.stdin.write(line + "\n")
            proc.stdin.flush()
            out = proc.stdout.readline()
            ms = (time.perf_counter() - t0) * 1000.0
            return json.loads(out), ms

        p1, cold_ms = send(json.dumps({"id": 1, "cmd": "ping"}))
        assert p1["ok"] is True and p1["id"] == 1
        pid = p1["pid"]

        p2, warm_ms = send(json.dumps({"id": 2, "cmd": "ping"}))
        assert p2["ok"] is True and p2["pid"] == pid and p2["id"] == 2

        bad, _ = send("{not valid json")
        assert bad["ok"] is False

        p3, _ = send(json.dumps({"id": 3, "cmd": "ping"}))
        assert p3["ok"] is True and p3["pid"] == pid

        s1, snap1_ms = send(json.dumps({"id": 4, "cmd": "snapshot", "max_elements": 15}))
        s2, snap2_ms = send(json.dumps({"id": 5, "cmd": "snapshot", "max_elements": 15}))
        assert s1["ok"] is True and s2["ok"] is True and s1["pid"] == s2["pid"] == pid

        bye, _ = send(json.dumps({"id": 6, "cmd": "quit"}))
        assert bye["ok"] is True
        rc = proc.wait(timeout=3)
        assert rc == 0, f"UIA worker exited {rc}"
        return {
            "status": "PASS",
            "pid_reused": pid,
            "ping_cold_ms": round(cold_ms, 1),
            "ping_warm_ms": round(warm_ms, 1),
            "snap1_ms": round(snap1_ms, 1),
            "snap2_ms": round(snap2_ms, 1),
            "elements_found": len(s2.get("elements", [])),
        }
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2)


def test_tts_protocol() -> dict:
    script = os.path.join(SCRIPTS, "tts_worker.py")
    proc = subprocess.Popen(
        [sys.executable, "-u", script],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        creationflags=CREATE_NO_WINDOW,
    )
    try:
        assert proc.stdin is not None and proc.stdout is not None
        ready = proc.stdout.readline().strip()
        assert ready.startswith("READY:"), f"Unexpected READY line: {ready}"
        backend = ready.split(":", 1)[1]

        proc.stdin.write("PING:42\n")
        proc.stdin.flush()
        pong = proc.stdout.readline().strip()
        assert pong == f"PONG:42:{backend}", f"Unexpected PONG: {pong}"

        proc.stdin.write("STATUS\n")
        proc.stdin.flush()
        status = proc.stdout.readline().strip()
        assert status.startswith("STATUS:"), f"Unexpected STATUS: {status}"

        proc.stdin.write("BOGUS\n")
        proc.stdin.flush()
        err = proc.stdout.readline().strip()
        assert err.startswith("ERROR:"), f"Unexpected ERROR: {err}"

        proc.stdin.write("QUIT\n")
        proc.stdin.flush()
        rc = proc.wait(timeout=3)
        assert rc == 0, f"TTS worker exited {rc}"
        return {"status": "PASS", "backend": backend, "voice_status": status}
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2)


def _find_edge_or_chrome() -> str | None:
    candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        os.path.join(os.environ.get("LOCALAPPDATA", ""), r"Google\Chrome\Application\chrome.exe"),
    ]
    for p in candidates:
        if p and os.path.isfile(p):
            return p
    return None


def test_cdp_browser_fixture() -> dict:
    browser_exe = _find_edge_or_chrome()
    if not browser_exe:
        return {"status": "SKIP", "reason": "Neither Edge nor Chrome found."}

    # Serve tests/fixtures on an ephemeral loopback port.
    class QuietHandler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=FIXTURES, **kwargs)
        def log_message(self, format, *args):
            pass

    http_port = free_port()
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", http_port), QuietHandler)
    srv_thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    srv_thread.start()

    cdp_port = free_port()
    user_data = tempfile.mkdtemp(prefix="skydesk-cdp-test-")
    proc = subprocess.Popen(
        [
            browser_exe,
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            f"--remote-debugging-port={cdp_port}",
            f"--user-data-dir={user_data}",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=CREATE_NO_WINDOW,
    )
    cdp_script = os.path.join(SCRIPTS, "cdp_bridge.py")

    def cdp(payload: dict) -> dict:
        payload["port"] = cdp_port
        out = subprocess.check_output(
            [sys.executable, "-u", cdp_script, json.dumps(payload)],
            text=True,
            timeout=15,
            creationflags=CREATE_NO_WINDOW,
        )
        return json.loads(out.strip())

    try:
        # Wait up to 8s for CDP debug port to become ready.
        detected = None
        for _ in range(32):
            d = cdp({"cmd": "detect"})
            if d.get("ok"):
                detected = d
                break
            time.sleep(0.25)
        assert detected is not None and detected["ok"], "CDP browser did not start."

        url = f"http://127.0.0.1:{http_port}/acceptance.html"
        nav = cdp({"cmd": "navigate", "url": url})
        assert nav["ok"] and nav["verified"] and nav["title"] == "SkyDesk Local Acceptance Fixture", nav
        tid = nav.get("tab_id")

        insp = cdp({"cmd": "inspect", "tab_id": tid})
        assert insp["ok"] and len(insp["page"]["elements"]) >= 3, insp

        filled = cdp({"cmd": "fill", "tab_id": tid, "selector": "#name-input", "value": "SkyDesk"})
        assert filled["ok"] and filled["verified"] and filled["value_now"] == "SkyDesk", filled

        clicked = cdp({"cmd": "click", "tab_id": tid, "selector": "#submit-btn"})
        assert clicked["ok"] and clicked["verified"], clicked

        waited = cdp({"cmd": "wait_for", "tab_id": tid, "selector": "#status", "contains": "GREETED:SkyDesk", "timeout_ms": 3000})
        assert waited["ok"] and waited["verified"], waited

        clicked2 = cdp({"cmd": "click", "tab_id": tid, "text": "Increment"})
        assert clicked2["ok"], clicked2
        cnt = cdp({"cmd": "wait_for", "tab_id": tid, "selector": "#counter", "contains": "1", "timeout_ms": 2000})
        assert cnt["ok"], cnt

        return {
            "status": "PASS",
            "browser": detected.get("browser"),
            "elements_seen": len(insp["page"]["elements"]),
            "verified_status": waited["text"],
        }
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except Exception:
            proc.kill()
        httpd.shutdown()
        shutil.rmtree(user_data, ignore_errors=True)


def main() -> None:
    results = {}
    failed = False
    for name, fn in [
        ("persistent_uia", test_persistent_uia),
        ("tts_protocol", test_tts_protocol),
        ("cdp_browser_fixture", test_cdp_browser_fixture),
    ]:
        try:
            results[name] = fn()
        except Exception as exc:
            results[name] = {"status": "FAIL", "error": str(exc)}
            failed = True
    print(json.dumps(results, indent=2))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
