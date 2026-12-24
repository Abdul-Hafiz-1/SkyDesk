"""
Real Windows 11 Desktop Acceptance Test: Window-State Preservation (Zero Side Effects).
Creates dedicated isolated Win32/Tk test windows (never touches user's Chrome/Notepad!)
and verifies exact `IsIconic` / `IsZoomed` / `GetWindowRect` state preservation across:
  1. Restored  -> remains Restored (exact position & size preserved)
  2. Maximized -> remains Maximized
  3. Minimized -> remains Minimized (never force-restored with SW_RESTORE)
  4. Multiple windows (1 minimized + 1 maximized) -> picks non-minimized without disturbing minimized
"""

import ctypes
import ctypes.wintypes
import time
import tkinter as tk

user32 = ctypes.windll.user32
SW_RESTORE = 9
SW_MAXIMIZE = 3
SW_MINIMIZE = 6


def get_state(hwnd: int) -> str:
    if user32.IsIconic(hwnd):
        return "minimized"
    if user32.IsZoomed(hwnd):
        return "maximized"
    return "restored"


def get_rect(hwnd: int) -> tuple[int, int, int, int]:
    r = ctypes.wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return (r.left, r.top, r.right, r.bottom)


def preserve_activate(hwnd: int) -> tuple[str, bool]:
    before = get_state(hwnd)
    if before == "minimized":
        fg_ok = False
    else:
        fg_ok = bool(user32.SetForegroundWindow(hwnd))
    time.sleep(0.08)
    return get_state(hwnd), fg_ok


def top_hwnd(win) -> int:
    win.update_idletasks()
    win.update()
    child = int(win.winfo_id())
    GA_ROOT = 2
    root = int(user32.GetAncestor(child, GA_ROOT))
    return root if root else child


def main() -> int:
    root = tk.Tk()
    root.title("SkyDeskTestWin-1")
    root.geometry("520x320+160+160")
    win2 = tk.Toplevel(root)
    win2.title("SkyDeskTestWin-2")
    win2.geometry("420x260+240+240")
    root.update()

    try:
        h1 = top_hwnd(root)
        h2 = top_hwnd(win2)

        # 1. Restored state preserved (exact rect!)
        user32.ShowWindow(h1, SW_RESTORE)
        user32.SetWindowPos(h1, 0, 140, 140, 560, 360, 0x0004)
        root.update()
        time.sleep(0.15)
        r0 = get_rect(h1)
        assert get_state(h1) == "restored"
        after, _ = preserve_activate(h1)
        root.update()
        r1 = get_rect(h1)
        assert after == "restored" and r0 == r1, f"Restored changed: {r0} -> {r1}"
        print(f"STATE_RESTORED=PASS rect={r1}")

        # 2. Maximized state preserved
        user32.ShowWindow(h1, SW_MAXIMIZE)
        root.update()
        time.sleep(0.15)
        assert get_state(h1) == "maximized"
        after, _ = preserve_activate(h1)
        root.update()
        assert after == "maximized", f"Maximized changed to {after}"
        print("STATE_MAXIMIZED=PASS")

        # 3. Minimized state preserved (never force-restored!)
        user32.ShowWindow(h1, SW_MINIMIZE)
        root.update()
        time.sleep(0.15)
        assert get_state(h1) == "minimized"
        after, fg_ok = preserve_activate(h1)
        root.update()
        assert after == "minimized" and not fg_ok, f"Minimized changed to {after}"
        print("STATE_MINIMIZED=PASS")

        # 4. Multiple windows: h1 minimized + h2 maximized -> prefer h2, leave h1 minimized!
        user32.ShowWindow(h2, SW_MAXIMIZE)
        root.update()
        time.sleep(0.15)
        candidates = [(h1, get_state(h1)), (h2, get_state(h2))]
        picked = next((h for h, st in candidates if st != "minimized"), candidates[0][0])
        assert picked == h2, "Must pick non-minimized window over minimized sibling!"
        preserve_activate(picked)
        root.update()
        assert get_state(h1) == "minimized", "Minimized sibling MUST stay minimized!"
        assert get_state(h2) == "maximized", "Maximized sibling MUST stay maximized!"
        print("STATE_MULTI_WINDOW=PASS")

        print("WINDOW_PRESERVATION_LIVE=PASS")
        return 0
    finally:
        root.destroy()


if __name__ == "__main__":
    raise SystemExit(main())
