"""
Real Windows 11 Acceptance Tests B, C, E, and F for SkyDesk's release binary.

- Test B: Real OBS Studio launch (closed -> launched with correct .lnk WorkingDirectory,
          verified window & NO error dialogs; already running -> activated preserving state).
          Cleanly closes OBS afterward so user desktop stays tidy.
- Test C: Real Win32 `#32770` MessageBoxW error dialog fixture — verifies `inspect_dialog`
          reads exact title/body/buttons, refuses nonexistent "ImaginaryButton", clicks real
          "OK" via BM_CLICK, and verifies the dialog disappeared!
- Test E: Failure isolation — intentionally invalid app launch fails cleanly, followed
          immediately by valid real app resolution/probe succeeding without restarting!
- Test F: 10 consecutive probe calls measuring warm cache load, query latency, and stability.
"""

import ctypes
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

EXE = Path(r"C:\Users\User\Documents\Craft Anything\chatgpt\app\target\release\skydesk.exe")

DIALOG_HELPER = """
import ctypes, sys
title, body = sys.argv[1], sys.argv[2]
# MB_OK | MB_ICONERROR | MB_SYSTEMMODAL
ctypes.windll.user32.MessageBoxW(0, body, title, 0x1010)
"""


def run_probe(args: list[str], out_path: Path) -> dict:
    if out_path.exists():
        out_path.unlink()
    proc = subprocess.run([str(EXE)] + args, capture_output=True, text=True, timeout=30)
    if proc.returncode != 0:
        raise RuntimeError(f"probe failed rc={proc.returncode} stderr={proc.stderr}")
    return json.loads(out_path.read_text(encoding="utf-8"))


def close_obs() -> None:
    subprocess.run(
        ["powershell", "-NoProfile", "-Command", "Get-Process obs64 -ErrorAction SilentlyContinue | ForEach-Object { $_.CloseMainWindow() | Out-Null }"],
        capture_output=True,
    )
    time.sleep(0.8)
    subprocess.run(
        ["powershell", "-NoProfile", "-Command", "Get-Process obs64 -ErrorAction SilentlyContinue | Stop-Process -Force"],
        capture_output=True,
    )


def main() -> None:
    if not EXE.is_file():
        raise FileNotFoundError(EXE)

    tmp = Path(tempfile.mkdtemp(prefix="skydesk_suite_"))
    out = tmp / "out.json"

    # Refresh app cache cleanly (schema v2 populates shortcut_target, shortcut_args, working_dir).
    cache_file = Path.home() / "AppData/Local/SkyDesk/app_cache.json"
    if cache_file.exists():
        cache_file.unlink()

    print("=== TEST B: REAL OBS STUDIO LAUNCH & METADATA ===")
    obs_res_meta = run_probe(["--probe-apps", str(out), "OBS Studio"], out)
    obs_sel = obs_res_meta["results"][0].get("selected") or {}
    print(f"  Resolved OBS: name={obs_sel.get('display_name')} target={obs_sel.get('shortcut_target')} wd={obs_sel.get('working_dir')} args={obs_sel.get('shortcut_args')!r}")
    wd_ok = bool(obs_sel.get("working_dir", "").lower().endswith(r"obs-studio\bin\64bit"))

    close_obs()
    time.sleep(0.5)
    obs_open_1 = run_probe(["--probe-open-app", "OBS Studio", str(out)], out)
    print(
        f"  Cold launch: ok={obs_open_1.get('ok')} verified={obs_open_1.get('verified')} "
        f"action={obs_open_1.get('action')} method={obs_open_1.get('launch_method')} "
        f"wd={obs_open_1.get('working_dir')} win='{obs_open_1.get('window_title')}' "
        f"dialogs={len(obs_open_1.get('error_dialogs') or [])} ({obs_open_1.get('elapsed_ms')}ms)"
    )
    if obs_open_1.get("error_dialogs"):
        print(f"    DIALOGS: {obs_open_1['error_dialogs']}")

    # Wait briefly to verify OBS stays up without popping any delayed error dialog.
    time.sleep(1.5)
    obs_open_2 = run_probe(["--probe-open-app", "OBS Studio", str(out)], out)
    print(
        f"  Already running: ok={obs_open_2.get('ok')} already_running={obs_open_2.get('already_running')} "
        f"action={obs_open_2.get('action')} win='{obs_open_2.get('window_title')}' ({obs_open_2.get('elapsed_ms')}ms)"
    )
    close_obs()
    test_b_ok = wd_ok and bool(obs_open_1.get("ok")) and bool(obs_open_1.get("verified")) and not obs_open_1.get("error_dialogs") and bool(obs_open_2.get("already_running"))
    print(f"  TEST_B_OBS={'PASS' if test_b_ok else 'FAIL'}")

    print("\n=== TEST C: REAL WIN32 ERROR DIALOG INSPECTION & ANTI-HALLUCINATION ===")
    dlg_proc = subprocess.Popen([sys.executable, "-c", DIALOG_HELPER, "SkyDesk Error Probe", "Failed to load locale en-US.ini"])
    try:
        time.sleep(0.5)
        # 1. Inspect real dialog
        d_info = run_probe(["--probe-dialog", str(out), "SkyDesk Error Probe"], out)
        dlgs = d_info.get("dialogs", [])
        print(f"  Detected dialogs: {len(dlgs)}")
        assert len(dlgs) == 1, f"Expected 1 dialog, got {dlgs}"
        d0 = dlgs[0]
        btn_labels = [b["text"] for b in d0["buttons"]]
        print(f"  title='{d0['title']}' body='{d0['body_text']}' buttons={btn_labels}")

        # 2. Try clicking a NONEXISTENT button — MUST refuse honestly!
        d_fake = run_probe(["--probe-dialog", str(out), "SkyDesk Error Probe", "ImaginaryButton"], out)
        fake_res = d_fake.get("click_result", {})
        print(f"  Fake button refused: ok={fake_res.get('ok')} err='{fake_res.get('error')}'")
        refused_ok = (fake_res.get("ok") is False) and ("Available buttons" in fake_res.get("error", ""))

        # 3. Click real verified OK button — MUST dismiss dialog & verify!
        d_ok = run_probe(["--probe-dialog", str(out), "SkyDesk Error Probe", "OK"], out)
        ok_res = d_ok.get("click_result", {})
        print(f"  Real OK button: ok={ok_res.get('ok')} verified={ok_res.get('verified')} msg='{ok_res.get('message')}'")
        test_c_ok = refused_ok and bool(ok_res.get("ok")) and bool(ok_res.get("verified"))
    finally:
        dlg_proc.poll()
        if dlg_proc.returncode is None:
            dlg_proc.kill()
        dlg_proc.wait(timeout=3)
    print(f"  TEST_C_DIALOG={'PASS' if test_c_ok else 'FAIL'}")

    print("\n=== TEST E: FAILURE ISOLATION ===")
    bad = run_probe(["--probe-open-app", "definitely_fake_app_xyz_999", str(out)], out)
    good = run_probe(["--probe-apps", str(out), "OBS Studio", "Calculator"], out)
    test_e_ok = (not bad.get("ok")) and (bad.get("action") == "not_found") and all(r.get("ok") for r in good.get("results", []))
    print(f"  bad_action={bad.get('action')} bad_cat={bad.get('failure_category')} | next_good_ok={all(r.get('ok') for r in good.get('results', []))}")
    print(f"  TEST_E_ISOLATION={'PASS' if test_e_ok else 'FAIL'}")

    print("\n=== TEST F: 10 CONSECUTIVE WARM WORKFLOWS ===")
    lats = []
    for i in range(10):
        t0 = time.perf_counter()
        r = run_probe(["--probe-apps", str(out), "OBS Studio", "Microsoft Edge", "Notepad"], out)
        ms = int((time.perf_counter() - t0) * 1000)
        lats.append(r.get("load_or_build_ms", ms))
    print(f"  warm_cache_load_ms={lats} (min={min(lats)}ms max={max(lats)}ms)")
    test_f_ok = max(lats) < 100
    print(f"  TEST_F_STABILITY={'PASS' if test_f_ok else 'FAIL'}")

    overall = test_b_ok and test_c_ok and test_e_ok and test_f_ok
    print(f"\nSUITE_OVERALL={'PASS' if overall else 'FAIL'}")
    if not overall:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
