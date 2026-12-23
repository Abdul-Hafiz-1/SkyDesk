"""
Real browser form acceptance test suite for SkyDesk (Tier 1 CDP semantic automation).
Runs locally against `tests/fixtures/form_acceptance.html` on an isolated headless
Microsoft Edge profile — ZERO API quota, ZERO disruption to personal apps or browser.

Verifies:
  1. Multi-field form fill & readback verification
  2. Below-the-fold field discovery & fill (`#notes`)
  3. Dropdown selection (`<select>` by label `"Company"`)
  4. Checkbox & radio state control (`#agree`, `#plan-free`)
  5. Conditional field detection (`#company-name` appears dynamically!)
  6. Validation error detection (`not-an-email` -> invalid -> recover with `ada@example.com`)
  7. Missing required field detection (`#company-name` missing before filling!)
  8. Physical cursor untouched (`GetCursorPos` identical before/after, `moved_physical_cursor == False`)
  9. Consequential Submit button NOT auto-clicked (`document.title != "SUBMITTED"`)
"""

import ctypes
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


class POINT(ctypes.Structure):
    _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]


def cursor_pos() -> tuple[int, int]:
    pt = POINT()
    ctypes.windll.user32.GetCursorPos(ctypes.byref(pt))
    return (pt.x, pt.y)


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def find_browser() -> str:
    for p in (
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    ):
        if os.path.isfile(p):
            return p
    raise RuntimeError("No Edge/Chrome executable found.")


def main() -> None:
    browser = find_browser()

    class QuietHandler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=FIXTURES, **kwargs)
        def log_message(self, fmt, *args):
            pass

    http_port = free_port()
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", http_port), QuietHandler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()

    cdp_port = free_port()
    user_data = tempfile.mkdtemp(prefix="skydesk-form-test-")
    proc = subprocess.Popen(
        [
            browser,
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

    pos_before = cursor_pos()
    try:
        for _ in range(32):
            if cdp({"cmd": "detect"}).get("ok"):
                break
            time.sleep(0.25)

        nav = cdp({"cmd": "navigate", "url": f"http://127.0.0.1:{http_port}/form_acceptance.html"})
        assert nav["ok"] and nav["verified"], nav
        tid = nav["tab_id"]

        # 1. Inspect entire form (including below-the-fold field `#notes`).
        insp = cdp({"cmd": "inspect_form", "tab_id": tid})
        assert insp["ok"] and insp["moved_physical_cursor"] is False and insp["tier"] == "browser_semantic", insp
        fields = insp["form"]["fields"]
        by_id = {f["id"]: f for f in fields}
        assert "notes" in by_id and by_id["notes"]["below_fold"] is True, "notes must be detected below the fold"
        assert "role" in by_id and len(by_id["role"]["options"]) == 4, by_id.get("role")

        # 2. Fill with BAD email + select Company (triggers conditional field + validation error!).
        bad_fill = cdp({
            "cmd": "fill_form",
            "tab_id": tid,
            "fields": [
                {"selector": "#full-name", "value": "Ada Lovelace"},
                {"selector": "#email", "value": "not-an-email"},
                {"selector": "#dob", "value": "1995-04-12"},
                {"selector": "#role", "value": "Company"},
                {"selector": "#plan-free", "value": True},
                {"selector": "#agree", "value": True},
                {"selector": "#notes", "value": "Filled below the fold"},
            ],
        })
        assert bad_fill["ok"] is True and bad_fill["moved_physical_cursor"] is False
        assert bad_fill["verified"] is False, "must NOT verify true with invalid email!"
        assert bad_fill["conditional_fields_added"] >= 1, f"expected conditional field, got {bad_fill}"
        assert any("email" in e.lower() for e in bad_fill["validation_errors"]), bad_fill["validation_errors"]
        assert "company-name" in bad_fill["missing_required"], bad_fill["missing_required"]

        # 3. Recover: fix email + fill newly revealed conditional `#company-name`.
        fix_fill = cdp({
            "cmd": "fill_form",
            "tab_id": tid,
            "fields": [
                {"selector": "#email", "value": "ada@example.com"},
                {"selector": "#company-name", "value": "Analytical Engines Ltd"},
            ],
        })
        assert fix_fill["ok"] and fix_fill["verified"] and fix_fill["moved_physical_cursor"] is False, fix_fill
        assert fix_fill["missing_required"] == [], fix_fill["missing_required"]
        assert fix_fill["validation_errors"] == [], fix_fill["validation_errors"]

        # 4. Confirm Submit was NOT auto-clicked.
        after = cdp({"cmd": "inspect_form", "tab_id": tid})
        assert after["form"]["title"] != "SUBMITTED", "form must NOT be auto-submitted!"

        pos_after = cursor_pos()
        assert pos_before == pos_after, f"Physical cursor moved: {pos_before} -> {pos_after}"

        print(json.dumps({
            "status": "PASS",
            "below_fold_detected": True,
            "conditional_fields_added": bad_fill["conditional_fields_added"],
            "validation_error_caught_and_recovered": True,
            "missing_required_caught": True,
            "physical_cursor_unmoved": (pos_before == pos_after),
            "auto_submit_prevented": True,
        }, indent=2))
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except Exception:
            proc.kill()
        httpd.shutdown()
        shutil.rmtree(user_data, ignore_errors=True)


if __name__ == "__main__":
    main()
