"""
SkyDesk 2.0 real headless Microsoft Edge CDP acceptance & latency benchmark suite.
Verifies: single tab, numeric +5, scroll_to_element, hidden file upload via DOM.setFileInputFiles,
element occlusion detection, and semantic drag-and-drop (zero physical mouse moves!).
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


def cdp(payload: dict, port: int) -> tuple[dict, int]:
    t0 = time.perf_counter()
    payload = {**payload, "port": port}
    out = subprocess.check_output([sys.executable, "-u", CDP_SCRIPT, json.dumps(payload)], text=True, timeout=15)
    ms = int((time.perf_counter() - t0) * 1000)
    return json.loads(out.strip()), ms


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
    threading.Thread(target=httpd.serve_forever, daemon=True).start()

    sample_file = os.path.join(tempfile.gettempdir(), "skydesk2_upload_sample.png")
    # Tiny valid 1x1 PNG header bytes for real DOM.setFileInputFiles check.
    with open(sample_file, "wb") as f:
        f.write(bytes.fromhex(
            "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489"
            "0000000d49444154789c63f8cfc0f01f00050001ff89993d1d0000000049454e44ae426082"
        ))

    cdp_port = 9444
    url = f"http://127.0.0.1:{http_port}/skydesk2_acceptance.html"
    tmp_profile = tempfile.mkdtemp(prefix="skydesk2_")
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
    timings = {}
    try:
        for _ in range(30):
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{cdp_port}/json/version", timeout=0.5).read()
                break
            except Exception:
                time.sleep(0.2)

        t1, timings["open_tab_ms"] = cdp({"cmd": "open_tab", "url": url}, cdp_port)
        assert t1["ok"] and t1["verified"] and not t1["already_open"], f"T1: {t1}"
        t1b, timings["dup_tab_ms"] = cdp({"cmd": "open_tab", "url": url}, cdp_port)
        assert t1b["ok"] and t1b["already_open"], f"T1b: {t1b}"
        time.sleep(0.4)

        num, timings["numeric_plus5_ms"] = cdp({"cmd": "adjust_numeric", "selector": "#qty", "delta": 5}, cdp_port)
        assert num["ok"] and num["verified"] and num["before"] == 5 and num["after"] == 10, f"NUM: {num}"

        up, timings["upload_file_ms"] = cdp({"cmd": "upload_file", "selector": "#hidden-file", "file_path": sample_file}, cdp_port)
        assert up["ok"] and up["verified"] and up["hidden_input"] and up["page_mentions_file"] and not up["moved_physical_cursor"], f"UP: {up}"

        occ, timings["occlusion_ms"] = cdp({"cmd": "element_state", "selector": "#blocked-btn"}, cdp_port)
        assert occ["ok"] and occ["exists"] and occ["obstructed"] and not occ["interactable"], f"OCC: {occ}"

        dd, timings["drag_drop_ms"] = cdp({"cmd": "drag_drop", "source_selector": "#drag-item", "dest_selector": "#dst-zone"}, cdp_port)
        assert dd["ok"] and dd["verified"] and not dd["moved_physical_cursor"], f"DD: {dd}"

        sc, timings["scroll_to_ms"] = cdp({"cmd": "scroll_to_element", "selector": "#target-btn"}, cdp_port)
        assert sc["ok"] and sc["verified"] and sc["scrolled"] and sc["in_viewport"], f"SC: {sc}"

        sc2, timings["scroll_noop_ms"] = cdp({"cmd": "scroll_to_element", "selector": "#target-btn"}, cdp_port)
        assert sc2["ok"] and sc2["already_visible"] and not sc2["scrolled"], f"SC2: {sc2}"

        print(json.dumps({"status": "PASS", "timings_ms": timings}, indent=2))
        return 0
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=4)
        except Exception:
            proc.kill()
        httpd.shutdown()
        try:
            os.remove(sample_file)
        except Exception:
            pass


if __name__ == "__main__":
    raise SystemExit(main())
