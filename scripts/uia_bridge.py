"""
Tier 1 Windows UI Automation bridge for SkyDesk using `pywinauto` (backend="uia").
Provides compact numbered JSON accessibility snapshots of the foreground window
and executes ONLY validated element IDs after verifying foreground-window identity.

Protocol (stdin/stdout JSON lines):
  IN:  {"cmd":"snapshot","max_elements":45}
  OUT: {"ok":true,"window":"Notepad","handle":12345,"elements":[{"id":1,"name":"New tab","role":"Button","bounds":[x1,y1,x2,y2],"enabled":true}]}

  IN:  {"cmd":"invoke","handle":12345,"target_id":1}
  OUT: {"ok":true,"action":"invoke","name":"New tab","center":[357,59]}
"""

import json
import sys

INTERACTIVE_TYPES = {
    "Button",
    "MenuItem",
    "TabItem",
    "Hyperlink",
    "Edit",
    "ComboBox",
    "CheckBox",
    "RadioButton",
    "ListItem",
    "TreeItem",
    "SplitButton",
    "ToggleButton",
}


class UiaBridge:
    def __init__(self) -> None:
        self._last_handle = None
        self._last_map = {}

    def _foreground_hwnd(self) -> int:
        import ctypes
        return int(ctypes.windll.user32.GetForegroundWindow())

    def snapshot(self, max_elements: int = 45) -> dict:
        from pywinauto import Desktop

        hwnd = self._foreground_hwnd()
        if not hwnd:
            return {"ok": False, "error": "No foreground window."}

        desk = Desktop(backend="uia")
        win = desk.window(handle=hwnd)
        title = ""
        try:
            title = (win.window_text() or "").strip()
        except Exception:
            pass

        elements = []
        id_map = {}
        try:
            for ctrl in win.descendants():
                if len(elements) >= max_elements:
                    break
                try:
                    info = ctrl.element_info
                    ctype = info.control_type or ""
                    if ctype not in INTERACTIVE_TYPES:
                        continue
                    if not ctrl.is_visible():
                        continue
                    enabled = bool(ctrl.is_enabled())
                    name = (info.name or "").strip()
                    if not name:
                        continue
                    rect = info.rectangle
                    if rect.width() <= 0 or rect.height() <= 0:
                        continue
                    eid = len(elements) + 1
                    elements.append(
                        {
                            "id": eid,
                            "name": name[:80],
                            "role": ctype,
                            "bounds": [rect.left, rect.top, rect.right, rect.bottom],
                            "enabled": enabled,
                        }
                    )
                    id_map[eid] = (ctrl, name, [rect.left, rect.top, rect.right, rect.bottom], enabled)
                except Exception:
                    continue
        except Exception as exc:
            return {"ok": False, "error": f"UIA scan failed: {exc}"}

        self._last_handle = hwnd
        self._last_map = id_map
        return {"ok": True, "window": title, "handle": hwnd, "elements": elements}

    def invoke(self, expected_handle: int, target_id: int) -> dict:
        # Strict validation: verify foreground window identity & known target ID.
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID."}
        fg = self._foreground_hwnd()
        if fg != expected_handle:
            return {"ok": False, "error": "Foreground window changed before action."}

        ctrl, name, bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled."}
        cx = (bounds[0] + bounds[2]) // 2
        cy = (bounds[1] + bounds[3]) // 2
        try:
            ctrl.invoke()
            return {"ok": True, "action": "invoke", "name": name, "center": [cx, cy]}
        except Exception:
            try:
                ctrl.click_input()
                return {"ok": True, "action": "click_input", "name": name, "center": [cx, cy]}
            except Exception as exc:
                return {"ok": False, "error": f"Could not invoke '{name}': {exc}"}


def main() -> None:
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    bridge = UiaBridge()
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
            cmd = req.get("cmd")
            if cmd == "snapshot":
                res = bridge.snapshot(int(req.get("max_elements", 45)))
            elif cmd == "invoke":
                res = bridge.invoke(int(req.get("handle", 0)), int(req.get("target_id", -1)))
            elif cmd == "quit":
                break
            else:
                res = {"ok": False, "error": f"Unknown command: {cmd}"}
        except Exception as exc:
            res = {"ok": False, "error": str(exc)}
        sys.stdout.write(json.dumps(res) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
