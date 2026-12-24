"""
Automated real headless Microsoft Edge CDP acceptance tests A-E:
  A: Single tab (duplicate open_tab returns already_open=true, tab count grows by exactly 1)
  B: Numeric increment (+1 exact, verified)
  C: Numeric decrement (-1 exact, verified)
  D: Conservative 1-notch scroll (delta_px.dy == 100, changed=true, verified=true)
  E: Semantic HTML5 drag-and-drop (Card A lands inside #drop-zone, moved_physical_cursor=false)
"""

import http.server
import json
import os
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FIXTURE_DIR = os.path.join(ROOT, "tests", "fixtures")
CDP_SCRIPT = os.path.join(ROOT, "scripts", "cdp_bridge.py")
EDGE_PATHS = [
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
]


def cdp(payload: dict, port: int) -> dict:
    payload = {**payload, "port": port}
    out = subprocess.check_output([sys.executable, "-u", CDP_SCRIPT, json.dumps(payload)], text=True, timeout=15)
    return json.loads(out.strip())


def main() -> int:
    edge = next((p for p in EDGE_PATHS if os.path.isfile(p)), None)
    if not edge:
        print("SKIP: Edge not found")
        return 0

    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=FIXTURE_DIR, **kwargs)
        def log_message(self, *args):
            pass

    httpd = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    http_port = httpd.server_address[1]
    t = threading.Thread(target=httpd.serve_forever, daemon=True)
    t.start()

    cdp_port = 9333
    url = f"http://127.0.0.1:{http_port}/reliability_tests.html"
    tmp_profile = tempfile.mkdtemp(prefix="skydesk_rel_")
    proc = subprocess.Popen(
        [
            edge,
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            f"--remote-debugging-port={cdp_port}",
            f"--user-data-dir={tmp_profile}",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        # Wait for CDP port
        ready = False
        for _ in range(30):
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{cdp_port}/json/version", timeout=0.5).read()
                ready = True
                break
            except Exception:
                time.sleep(0.2)
        assert ready, "CDP port did not come up"

        # Test A: Single tab (verify exact same tab_id reused and already_open=True)
        t1 = cdp({"cmd": "open_tab", "url": url}, cdp_port)
        assert t1["ok"] and t1["verified"] and not t1["already_open"], f"T1 failed: {t1}"
        t2 = cdp({"cmd": "open_tab", "url": url}, cdp_port)
        assert t2["ok"] and t2["already_open"] and t2["tab_id"] == t1["tab_id"], f"T2 dup failed: {t2}"
        print("TEST_A_SINGLE_TAB=PASS")

        time.sleep(0.4)

        # Test B: Numeric increment (+1)
        inc = cdp({"cmd": "adjust_numeric", "selector": "#qty", "delta": 1}, cdp_port)
        assert inc["ok"] and inc["verified"] and inc["before"] == 5 and inc["after"] == 6, f"INC failed: {inc}"
        print("TEST_B_NUMERIC_INC=PASS")

        # Test C: Numeric decrement (-1)
        dec = cdp({"cmd": "adjust_numeric", "selector": "#qty", "delta": -1}, cdp_port)
        assert dec["ok"] and dec["verified"] and dec["before"] == 6 and dec["after"] == 5, f"DEC failed: {dec}"
        print("TEST_C_NUMERIC_DEC=PASS")

        # Test D: Conservative 1-notch scroll
        sc = cdp({"cmd": "scroll_page", "direction": "down", "amount": 1}, cdp_port)
        assert sc["ok"] and sc["verified"] and sc["changed"] and sc["delta_px"]["dy"] == 100, f"SCROLL failed: {sc}"
        print("TEST_D_CONSERVATIVE_SCROLL=PASS")

        # Test E: Semantic HTML5 drag-and-drop (no physical mouse move)
        dd = cdp({"cmd": "drag_drop", "source_selector": "#item-a", "dest_selector": "#drop-zone"}, cdp_port)
        assert dd["ok"] and dd["verified"] and dd["moved_into_dest"] and not dd["moved_physical_cursor"], f"DRAG failed: {dd}"
        print("TEST_E_DRAG_DROP=PASS")

        print("ALL_RELIABILITY_ACCEPTANCE=PASS")
        return 0
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=4)
        except Exception:
            proc.kill()
        httpd.shutdown()


if __name__ == "__main__":
    raise SystemExit(main())
