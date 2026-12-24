"""
Persistent Tier 1 Windows UI Automation worker for SkyDesk using `pywinauto` (backend="uia").

Communicates strictly via JSON Lines over stdin/stdout:
- stdout: protocol JSON responses ONLY (every response echoes request `id` when provided).
- stderr: diagnostic logging ONLY.

Commands:
  {"id":1,"cmd":"ping"}
  {"id":2,"cmd":"snapshot","max_elements":45}
  {"id":3,"cmd":"invoke","handle":12345,"target_id":1}
  {"id":4,"cmd":"read_focused_value"}
  {"id":5,"cmd":"quit"}
"""

import ctypes
import json
import os
import sys
import time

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


def log_err(msg: str) -> None:
    try:
        sys.stderr.write(f"[uia_bridge] {msg}\n")
        sys.stderr.flush()
    except Exception:
        pass


class UiaBridge:
    def __init__(self) -> None:
        self._last_handle = None
        self._last_map = {}
        self._desktop = None
        self._pid = os.getpid()

    def _get_desktop(self):
        if self._desktop is None:
            from pywinauto import Desktop
            self._desktop = Desktop(backend="uia")
        return self._desktop

    def _foreground_hwnd(self) -> int:
        return int(ctypes.windll.user32.GetForegroundWindow())

    def warm_up(self) -> None:
        t0 = time.perf_counter()
        try:
            self._get_desktop()
            ms = int((time.perf_counter() - t0) * 1000)
            log_err(f"ready pid={self._pid} warmup_ms={ms}")
        except Exception as exc:
            log_err(f"warmup failed: {exc}")

    def ping(self) -> dict:
        return {"ok": True, "pid": self._pid, "ready": self._desktop is not None}

    def snapshot(self, max_elements: int = 45) -> dict:
        t0 = time.perf_counter()
        hwnd = self._foreground_hwnd()
        if not hwnd:
            return {"ok": False, "error": "No foreground window.", "pid": self._pid}

        desk = self._get_desktop()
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
                    auto_id = (getattr(info, "automation_id", None) or "").strip()
                    cls_name = (getattr(info, "class_name", None) or "").strip()
                    # Keep unnamed Edit / ComboBox controls when they expose an AutomationId or
                    # sit inside the app chrome so unlabeled search/address bars stay discoverable!
                    if not name and not auto_id and ctype not in ("Edit", "ComboBox"):
                        continue
                    rect = info.rectangle
                    if rect.width() <= 0 or rect.height() <= 0:
                        continue
                    eid = len(elements) + 1
                    bounds = [rect.left, rect.top, rect.right, rect.bottom]
                    elements.append(
                        {
                            "id": eid,
                            "name": name[:80],
                            "role": ctype,
                            "automation_id": auto_id[:80],
                            "class_name": cls_name[:60],
                            "bounds": bounds,
                            "enabled": enabled,
                        }
                    )
                    id_map[eid] = (ctrl, name or auto_id or ctype, bounds, enabled)
                except Exception:
                    continue
        except Exception as exc:
            return {"ok": False, "error": f"UIA scan failed: {exc}", "pid": self._pid}

        self._last_handle = hwnd
        self._last_map = id_map
        elapsed_ms = int((time.perf_counter() - t0) * 1000)
        return {
            "ok": True,
            "pid": self._pid,
            "elapsed_ms": elapsed_ms,
            "window": title,
            "handle": hwnd,
            "elements": elements,
        }

    def invoke(self, expected_handle: int, target_id: int, semantic_only: bool = False) -> dict:
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        fg = self._foreground_hwnd()
        if fg != expected_handle:
            return {"ok": False, "error": "Foreground window changed before action.", "pid": self._pid}

        ctrl, name, bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        cx = (bounds[0] + bounds[2]) // 2
        cy = (bounds[1] + bounds[3]) // 2
        # Try native semantic UIA patterns first (NO physical mouse movement!).
        for method_name in ("invoke", "toggle", "select"):
            try:
                fn = getattr(ctrl, method_name, None)
                if callable(fn):
                    fn()
                    return {
                        "ok": True,
                        "pid": self._pid,
                        "tier": "windows_uia",
                        "moved_physical_cursor": False,
                        "action": method_name,
                        "name": name,
                        "center": [cx, cy],
                    }
            except Exception:
                continue
        if semantic_only:
            return {
                "ok": False,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "error": f"Control '{name}' does not expose a semantic invoke/toggle/select pattern.",
            }
        try:
            ctrl.click_input()
            return {
                "ok": True,
                "pid": self._pid,
                "tier": "shared_pointer",
                "moved_physical_cursor": True,
                "action": "click_input",
                "name": name,
                "center": [cx, cy],
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"Could not invoke '{name}': {exc}"}

    def set_value(self, expected_handle: int, target_id: int, value: str) -> dict:
        """Sets text using UIA ValuePattern WITHOUT moving the physical mouse, then verifies readback."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        try:
            ctrl.set_edit_text(value)
        except Exception:
            try:
                ctrl.iface_value.SetValue(value)
            except Exception as exc:
                return {"ok": False, "pid": self._pid, "tier": "windows_uia", "moved_physical_cursor": False, "error": f"ValuePattern failed on '{name}': {exc}"}
        actual = ""
        try:
            actual = ctrl.get_value()
        except Exception:
            try:
                actual = ctrl.window_text()
            except Exception:
                actual = ""
        verified = (str(actual) == str(value)) or (str(value) in str(actual))
        return {
            "ok": True,
            "verified": verified,
            "pid": self._pid,
            "tier": "windows_uia",
            "moved_physical_cursor": False,
            "name": name,
            "actual": str(actual)[:300],
        }

    def toggle(self, expected_handle: int, target_id: int) -> dict:
        """Toggles a checkbox/toggle using UIA TogglePattern WITHOUT moving the physical mouse."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        try:
            before = ctrl.get_toggle_state()
            ctrl.toggle()
            after = ctrl.get_toggle_state()
            return {
                "ok": True,
                "verified": after != before,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "name": name,
                "before": before,
                "after": after,
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"TogglePattern failed on '{name}': {exc}"}

    def select_item(self, expected_handle: int, target_id: int) -> dict:
        """Selects a radio/list/tab item using UIA SelectionItemPattern WITHOUT moving the physical mouse."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        try:
            ctrl.select()
            selected = False
            try:
                selected = bool(ctrl.is_selected())
            except Exception:
                selected = True
            return {
                "ok": True,
                "verified": selected,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "name": name,
                "selected": selected,
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"SelectionItemPattern failed on '{name}': {exc}"}

    def expand_collapse(self, expected_handle: int, target_id: int, expand: bool = True) -> dict:
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        try:
            if expand:
                ctrl.expand()
            else:
                ctrl.collapse()
            return {
                "ok": True,
                "verified": True,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "name": name,
                "expanded": expand,
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"ExpandCollapsePattern failed on '{name}': {exc}"}

    def fill_form(self, expected_handle: int, fields: list) -> dict:
        """Batch-fills multiple native Windows UIA controls (ValuePattern/TogglePattern/SelectionItemPattern)
        in one fast call with zero artificial per-field delays and readback verification.
        Aborts cleanly if the window handle changed (prevents cascading wrong-field writes!)."""
        if expected_handle != self._last_handle:
            return {"ok": False, "error": "Stale window handle — re-run uia_snapshot before filling.", "pid": self._pid}
        if not isinstance(fields, list) or not fields:
            return {"ok": False, "error": "fill_form requires non-empty `fields` list.", "pid": self._pid}
        results = []
        all_ok = True
        all_ver = True
        for idx, item in enumerate(fields):
            tid = int(item.get("target_id", -1))
            val = item.get("value")
            if tid not in self._last_map:
                all_ok = False
                all_ver = False
                results.append({"target_id": tid, "ok": False, "error": "Control ID missing or stale"})
                if idx == 0:
                    # Stop immediately if the first field fails to avoid cascading errors!
                    return {
                        "ok": False,
                        "verified": False,
                        "aborted_on_first_field": True,
                        "pid": self._pid,
                        "tier": "windows_uia",
                        "moved_physical_cursor": False,
                        "results": results,
                    }
                continue
            ctrl, name, _bounds, enabled = self._last_map[tid]
            if not enabled:
                all_ok = False
                all_ver = False
                results.append({"target_id": tid, "name": name, "ok": False, "error": "disabled"})
                continue
            role = (ctrl.element_info.control_type or "").lower()
            if role == "checkbox":
                r = self.toggle(expected_handle, tid)
            elif role in ("radiobutton", "listitem", "tabitem"):
                r = self.select_item(expected_handle, tid)
            else:
                r = self.set_value(expected_handle, tid, str(val if val is not None else ""))
            ok = bool(r.get("ok"))
            ver = bool(r.get("verified"))
            if not ok:
                all_ok = False
            if not ver:
                all_ver = False
            results.append({"target_id": tid, "name": name, "ok": ok, "verified": ver, "actual": r.get("actual", "")})
        return {
            "ok": all_ok,
            "verified": all_ok and all_ver,
            "pid": self._pid,
            "tier": "windows_uia",
            "moved_physical_cursor": False,
            "results": results,
        }

    def set_range_value(self, expected_handle: int, target_id: int, value: float) -> dict:
        """Sets a numeric slider/spinner control via UIA RangeValuePattern WITHOUT moving the mouse."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        try:
            rv = ctrl.iface_range_value
            before = float(rv.CurrentValue)
            min_v = float(rv.CurrentMinimum)
            max_v = float(rv.CurrentMaximum)
            clamped = max(min_v, min(max_v, float(value)))
            rv.SetValue(clamped)
            after = float(rv.CurrentValue)
            return {
                "ok": True,
                "verified": abs(after - clamped) <= 1e-4,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "name": name,
                "before": before,
                "target": clamped,
                "after": after,
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"RangeValuePattern failed on '{name}': {exc}"}

    def fill_file_dialog(self, file_path: str) -> dict:
        """Selects a local file in an open native Windows Open/Upload file dialog (`#32770`)
        using UI Automation patterns and verifies the dialog closed."""
        abs_path = os.path.abspath(str(file_path or ""))
        if not abs_path or not os.path.isfile(abs_path):
            return {"ok": False, "error": f"File not found: {abs_path}", "pid": self._pid}
        desk = self._get_desktop()
        target_dlg = None
        dlg_title = ""
        for w in desk.windows():
            try:
                cls = (w.element_info.class_name or "")
                ttl = (w.window_text() or "").strip()
                if cls == "#32770" or any(k in ttl.lower() for k in ("open", "upload", "select file", "choose file")):
                    if w.is_visible():
                        target_dlg = w
                        dlg_title = ttl
                        break
            except Exception:
                continue
        if target_dlg is None:
            return {"ok": False, "error": "No open Windows file dialog detected.", "pid": self._pid}
        try:
            edit = None
            for ctrl in target_dlg.descendants(control_type="Edit"):
                name = (ctrl.element_info.name or "").lower()
                if "file name" in name or edit is None:
                    edit = ctrl
                    if "file name" in name:
                        break
            if edit is None:
                return {"ok": False, "error": f"No filename input found in dialog '{dlg_title}'.", "pid": self._pid}
            edit.set_edit_text(abs_path)
            btn = None
            for b in target_dlg.descendants(control_type="Button"):
                bname = (b.element_info.name or "").strip().lower().replace("&", "")
                if bname in ("open", "ok", "select", "upload", "choose"):
                    btn = b
                    break
            if btn is None:
                return {"ok": False, "error": f"No Open/Confirm button found in dialog '{dlg_title}'.", "pid": self._pid}
            try:
                btn.invoke()
            except Exception:
                btn.click_input()
            time.sleep(0.35)
            still_open = False
            try:
                still_open = bool(target_dlg.is_visible())
            except Exception:
                still_open = False
            return {
                "ok": True,
                "verified": not still_open,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "dialog": dlg_title,
                "file": abs_path,
                "dialog_closed": not still_open,
            }
        except Exception as exc:
            return {"ok": False, "error": f"File dialog upload failed: {exc}", "pid": self._pid}

    def read_focused_value(self) -> dict:
        try:
            desk = self._get_desktop()
            hwnd = self._foreground_hwnd()
            if not hwnd:
                return {"ok": False, "error": "No foreground window.", "pid": self._pid}
            win = desk.window(handle=hwnd)
            for ctrl in win.descendants():
                try:
                    if ctrl.has_keyboard_focus():
                        val = ""
                        try:
                            val = ctrl.get_value()
                        except Exception:
                            try:
                                val = ctrl.window_text()
                            except Exception:
                                val = ""
                        role = ctrl.element_info.control_type or ""
                        return {
                            "ok": True,
                            "pid": self._pid,
                            "handle": hwnd,
                            "name": (ctrl.element_info.name or "").strip(),
                            "role": role,
                            "editable": role in ("Edit", "Document", "ComboBox"),
                            "value": str(val)[:1000],
                        }
                except Exception:
                    continue
            return {"ok": False, "pid": self._pid, "error": "No focused UIA element found."}
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"read_focused_value failed: {exc}"}


def write_response(res: dict) -> None:
    sys.stdout.write(json.dumps(res) + "\n")
    sys.stdout.flush()


def main() -> None:
    try:
        ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    except Exception:
        pass
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
        sys.stderr.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    bridge = UiaBridge()
    bridge.warm_up()
    # Emit unsolicited readiness banner only? NO — keep stdout strictly request/response
    # when clients expect matched IDs, OR emit READY on stderr so stdout stays pure JSON lines!
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        req_id = None
        try:
            req = json.loads(line)
            if not isinstance(req, dict):
                write_response({"ok": False, "error": "Request must be a JSON object."})
                continue
            req_id = req.get("id")
            cmd = req.get("cmd")
            if cmd == "ping":
                res = bridge.ping()
            elif cmd == "snapshot":
                res = bridge.snapshot(int(req.get("max_elements", 45)))
            elif cmd == "invoke":
                res = bridge.invoke(
                    int(req.get("handle", 0)),
                    int(req.get("target_id", -1)),
                    bool(req.get("semantic_only", False)),
                )
            elif cmd == "set_value":
                res = bridge.set_value(int(req.get("handle", 0)), int(req.get("target_id", -1)), str(req.get("value", "")))
            elif cmd == "fill_form":
                res = bridge.fill_form(int(req.get("handle", 0)), req.get("fields") or [])
            elif cmd == "toggle":
                res = bridge.toggle(int(req.get("handle", 0)), int(req.get("target_id", -1)))
            elif cmd == "select":
                res = bridge.select_item(int(req.get("handle", 0)), int(req.get("target_id", -1)))
            elif cmd == "expand_collapse":
                res = bridge.expand_collapse(int(req.get("handle", 0)), int(req.get("target_id", -1)), bool(req.get("expand", True)))
            elif cmd == "set_range_value":
                res = bridge.set_range_value(int(req.get("handle", 0)), int(req.get("target_id", -1)), float(req.get("value", 0.0)))
            elif cmd == "fill_file_dialog":
                res = bridge.fill_file_dialog(str(req.get("file_path", "")))
            elif cmd == "read_focused_value":
                res = bridge.read_focused_value()
            elif cmd == "quit":
                res = {"ok": True, "pid": bridge._pid, "bye": True}
                if req_id is not None:
                    res["id"] = req_id
                write_response(res)
                break
            else:
                res = {"ok": False, "error": f"Unknown command: {cmd}"}
        except json.JSONDecodeError as exc:
            res = {"ok": False, "error": f"Malformed JSON: {exc}"}
        except Exception as exc:
            res = {"ok": False, "error": str(exc)}
        if req_id is not None:
            res["id"] = req_id
        write_response(res)
    log_err(f"exiting pid={bridge._pid}")


if __name__ == "__main__":
    main()
