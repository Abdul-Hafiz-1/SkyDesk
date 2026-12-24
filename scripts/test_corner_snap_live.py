"""
Real Windows 11 Live Acceptance Test for SkyDesk's Native WindowManager & ApplicationRegistry.

Invokes the ACTUAL compiled release binary `target/release/skydesk.exe` (`--probe-snap`, `--probe-apps`)
against real isolated Win32 overlapped windows (with real DWM invisible drop-shadow borders at current DPI)
and against real installed Windows applications on this machine.
"""

import ctypes
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

EXE = Path(r"C:\Users\User\Documents\Craft Anything\chatgpt\app\target\release\skydesk.exe")

WIN_HELPER = """
import ctypes, ctypes.wintypes as wt, sys, time, tkinter as tk
try:
    ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
except Exception:
    pass
title, w, h, minw, minh, out_file = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]), sys.argv[6]
root = tk.Tk()
root.title(title)
root.geometry(f"{w}x{h}+200+180")
root.minsize(minw, minh)
tk.Label(root, text=title).pack(padx=20, pady=20)
root.update_idletasks()
root.update()
hwnd = ctypes.windll.user32.GetAncestor(wt.HWND(root.winfo_id()), 2)
with open(out_file, "w") as f:
    f.write(str(int(hwnd)))
root.mainloop()
"""


def run_probe(args: list[str], out_path: Path) -> dict:
    if out_path.exists():
        out_path.unlink()
    proc = subprocess.run([str(EXE)] + args, capture_output=True, text=True, timeout=30)
    if proc.returncode != 0:
        raise RuntimeError(f"probe failed rc={proc.returncode} stderr={proc.stderr}")
    return json.loads(out_path.read_text(encoding="utf-8"))


def spawn_tk_window(title: str, w: int, h: int, minw: int, minh: int, hwnd_file: Path) -> tuple[subprocess.Popen, int]:
    if hwnd_file.exists():
        hwnd_file.unlink()
    proc = subprocess.Popen(
        [sys.executable, "-c", WIN_HELPER, title, str(w), str(h), str(minw), str(minh), str(hwnd_file)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    for _ in range(50):
        if hwnd_file.exists() and hwnd_file.read_text().strip():
            return proc, int(hwnd_file.read_text().strip())
        time.sleep(0.05)
    proc.kill()
    raise RuntimeError("Timed out waiting for Win32 test window")


def main() -> None:
    if not EXE.is_file():
        raise FileNotFoundError(f"Missing release binary: {EXE}")

    tmp = Path(tempfile.mkdtemp(prefix="skydesk_probe_"))
    snap_out = tmp / "snap.json"
    apps_out = tmp / "apps.json"
    hwnd_file = tmp / "hwnd.txt"

    # 1. Real Windows 11 overlapped test window (standard frame + DWM shadow).
    p1, hwnd = spawn_tk_window("SkyDesk Snap Probe", 520, 360, 180, 120, hwnd_file)
    all_snap_ok = True
    try:
        positions = [
            "top-left",
            "top-right",
            "bottom-left",
            "bottom-right",
            "left",
            "right",
            "top",
            "bottom",
            "center",
            "maximize",
        ]
        print("=== REAL WIN32 DWM CORNER & HALF SNAPPING TEST ===")
        for pos in positions:
            t0 = time.perf_counter()
            rep = run_probe(["--probe-snap", str(hwnd), pos, str(snap_out)], snap_out)
            ms = int((time.perf_counter() - t0) * 1000)
            exact = rep.get("exact_match", False)
            max_dev = rep.get("max_deviation_px", -1)
            insets = rep.get("dwm_insets", {})
            ok = bool(rep.get("verified")) and (pos == "maximize" or max_dev <= 2)
            print(
                f"  [{'PASS' if ok else 'FAIL'}] {pos:12s} "
                f"req={rep.get('requested_visible')} dwm={rep.get('actual_visible_dwm')} "
                f"insets=L{insets.get('left')}T{insets.get('top')}R{insets.get('right')}B{insets.get('bottom')} "
                f"max_dev={max_dev}px exact={exact} dpi={rep.get('dpi')} ({ms}ms)"
            )
            if not ok:
                all_snap_ok = False
    finally:
        p1.kill()
        p1.wait(timeout=3)

    # 2. App min-size constraint detection (window refuses to shrink below 1100x650).
    p2, hwnd2 = spawn_tk_window("SkyDesk MinSize Probe", 1120, 660, 1100, 650, hwnd_file)
    try:
        min_rep = run_probe(["--probe-snap", str(hwnd2), "top-left", str(snap_out)], snap_out)
        clamped_ok = bool(min_rep.get("clamped_by_app"))
        print(
            f"  [{'PASS' if clamped_ok else 'FAIL'}] min_size_clamp "
            f"clamped={min_rep.get('clamped_by_app')} err={min_rep.get('error')}"
        )
    finally:
        p2.kill()
        p2.wait(timeout=3)

    # 3. Real Windows ApplicationRegistry discovery & multi-stage resolution.
    print("\n=== REAL WINDOWS APPLICATION REGISTRY TEST ===")
    queries = [
        "Microsoft Edge",
        "google crom",
        "anti gravity",
        "my browser",
        "code editor",
        "Calculator",
        "Notepad",
        "totally_nonexistent_xyzzy_999",
    ]
    app_rep = run_probe(["--probe-apps", str(apps_out)] + queries, apps_out)
    print(f"  Indexed {app_rep.get('indexed_count')} real Windows apps in {app_rep.get('load_or_build_ms')}ms")
    for r in app_rep.get("results", []):
        sel = r.get("selected") or {}
        print(
            f"  q={r['query']:32s} ok={str(r['ok']):5s} amb={str(r['ambiguous']):5s} "
            f"stage={sel.get('stage','-'):10s} conf={sel.get('confidence',0):.2f} "
            f"-> {sel.get('display_name', r.get('clarification','-'))} ({r['resolve_ms']}ms)"
        )

    app_rep_warm = run_probe(["--probe-apps", str(apps_out), "Notepad"], apps_out)
    print(f"  Warm cache load: {app_rep_warm.get('load_or_build_ms')}ms")

    bad = [r for r in app_rep["results"] if r["query"] == "totally_nonexistent_xyzzy_999"][0]
    apps_ok = (app_rep.get("indexed_count", 0) >= 10) and (not bad["ok"]) and (not bad["selected"])

    overall = all_snap_ok and clamped_ok and apps_ok
    print(f"\nCORNER_SNAP_LIVE={'PASS' if all_snap_ok else 'FAIL'} MIN_SIZE_CLAMP={'PASS' if clamped_ok else 'FAIL'} APP_REGISTRY_LIVE={'PASS' if apps_ok else 'FAIL'}")
    print(f"OVERALL={'PASS' if overall else 'FAIL'}")
    if not overall:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
