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
    "Menu",
    "MenuBar",
    "TabItem",
    "Hyperlink",
    "Edit",
    "Document",
    "ComboBox",
    "CheckBox",
    "RadioButton",
    "List",
    "ListItem",
    "DataItem",
    "TreeItem",
    "SplitButton",
    "ToggleButton",
    "Slider",
    "Spinner",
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
                    is_offscreen = False
                    try:
                        is_offscreen = bool(info.element.CurrentIsOffscreen)
                    except Exception:
                        pass
                    name = (info.name or "").strip()
                    auto_id = (getattr(info, "automation_id", None) or "").strip()
                    cls_name = (getattr(info, "class_name", None) or "").strip()
                    # Keep unnamed Edit / Document / ComboBox / Slider controls discoverable!
                    if not name and not auto_id and ctype not in ("Edit", "Document", "ComboBox", "Slider", "Spinner"):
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
                            "offscreen": is_offscreen,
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
            return {"ok": False, "error": f"Target '{name}' is disabled.", "disabled": True, "pid": self._pid}
        try:
            if bool(ctrl.iface_value.CurrentIsReadOnly):
                return {"ok": False, "error": f"Target '{name}' is read-only.", "read_only": True, "pid": self._pid, "tier": "windows_uia", "moved_physical_cursor": False}
        except Exception:
            pass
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

    def toggle(self, expected_handle: int, target_id: int, desired_state=None) -> dict:
        """State-aware checkbox/toggle via UIA TogglePattern (never blind-toggles!).
        If `desired_state` is bool/0/1, leaves the control alone when already in that state."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "disabled": True, "pid": self._pid}
        try:
            if bool(ctrl.iface_value.CurrentIsReadOnly):
                return {"ok": False, "error": f"Target '{name}' is read-only.", "read_only": True, "pid": self._pid, "tier": "windows_uia", "moved_physical_cursor": False}
        except Exception:
            pass
        try:
            before = int(ctrl.get_toggle_state())
            want = None
            if isinstance(desired_state, bool):
                want = 1 if desired_state else 0
            elif isinstance(desired_state, (int, float)):
                want = 1 if desired_state else 0
            if want is not None and before == want:
                return {
                    "ok": True,
                    "verified": True,
                    "unchanged": True,
                    "pid": self._pid,
                    "tier": "windows_uia",
                    "moved_physical_cursor": False,
                    "name": name,
                    "before": before,
                    "after": before,
                }
            ctrl.toggle()
            after = int(ctrl.get_toggle_state())
            verified = (after == want) if want is not None else (after != before)
            return {
                "ok": True,
                "verified": verified,
                "pid": self._pid,
                "tier": "windows_uia",
                "moved_physical_cursor": False,
                "name": name,
                "before": before,
                "after": after,
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"TogglePattern failed on '{name}': {exc}"}

    def _collect_popup_options(self, parent_ctrl, max_items: int = 60) -> list:
        """Collects visible options from BOTH the dropdown's subtree AND any desktop-level
        popup window (ComboLBox, PopupMenu, Menu, WinUI3 PopupWindowSiteBridge, etc.)."""
        items = []
        seen = set()

        def harvest(container):
            try:
                for child in container.descendants():
                    if len(items) >= max_items:
                        return
                    try:
                        info = child.element_info
                        rt = info.control_type or ""
                        if rt not in ("ListItem", "MenuItem", "ComboBoxItem", "DataItem", "TreeItem"):
                            continue
                        if not child.is_visible():
                            continue
                        txt = (info.name or "").strip()
                        if not txt:
                            continue
                        r = info.rectangle
                        key = (txt.lower(), r.left, r.top)
                        if key in seen:
                            continue
                        seen.add(key)
                        items.append((child, txt, [r.left, r.top, r.right, r.bottom]))
                    except Exception:
                        continue
            except Exception:
                pass

        harvest(parent_ctrl)
        if not items:
            desk = self._get_desktop()
            for w in desk.windows():
                try:
                    cls = (w.element_info.class_name or "").lower()
                    rt = (w.element_info.control_type or "").lower()
                    if any(k in cls for k in ("combolbox", "popup", "menu", "dropdown", "xaml", "chrome_widgetwin")) or rt in ("menu", "list", "pane"):
                        if w.is_visible():
                            harvest(w)
                            if len(items) >= max_items:
                                break
                except Exception:
                    continue
        return items

    def inspect_dropdown(self, expected_handle: int, target_id: int) -> dict:
        """Opens (if collapsed) a ComboBox / Menu / SplitButton and lists its real visible options."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Dropdown '{name}' is disabled.", "pid": self._pid}
        opened = False
        try:
            ctrl.expand()
            opened = True
        except Exception:
            try:
                ctrl.click_input()
                opened = True
            except Exception:
                pass
        time.sleep(0.18)
        raw_opts = self._collect_popup_options(ctrl)
        options = [{"index": i, "text": txt, "bounds": b} for i, (_, txt, b) in enumerate(raw_opts)]
        return {
            "ok": opened or bool(options),
            "verified": bool(options),
            "pid": self._pid,
            "tier": "windows_uia",
            "name": name,
            "opened": opened,
            "option_count": len(options),
            "options": options,
        }

    def select_dropdown_option(self, expected_handle: int, target_id: int, option_text: str = "", option_index: int = -1) -> dict:
        """Expands a dropdown, locates the matching option across subtree & desktop popups,
        selects it via SelectionItemPattern/InvokePattern/click, and verifies the resulting value."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Dropdown '{name}' is disabled.", "pid": self._pid}
        before = ""
        try:
            before = str(ctrl.get_value() or "")
        except Exception:
            try:
                before = str(ctrl.window_text() or "")
            except Exception:
                pass
        opened = False
        try:
            ctrl.expand()
            opened = True
        except Exception:
            try:
                ctrl.click_input()
                opened = True
            except Exception:
                pass
        time.sleep(0.20)
        opts = self._collect_popup_options(ctrl)
        if not opts:
            return {
                "ok": False,
                "verified": False,
                "pid": self._pid,
                "error": f"Dropdown '{name}' opened={opened} but no visible options could be inspected.",
            }
        chosen = None
        want = str(option_text or "").strip().lower()
        if option_index >= 0 and option_index < len(opts):
            chosen = opts[option_index]
        elif want:
            chosen = next((o for o in opts if o[1].lower() == want), None)
            if chosen is None:
                chosen = next((o for o in opts if want in o[1].lower()), None)
        if chosen is None:
            try:
                ctrl.collapse()
            except Exception:
                pass
            return {
                "ok": False,
                "verified": False,
                "pid": self._pid,
                "error": f"Option '{option_text or option_index}' not found in '{name}'.",
                "available_options": [o[1] for o in opts[:25]],
            }
        opt_ctrl, opt_name, _ob = chosen
        moved_cursor = False
        try:
            opt_ctrl.select()
        except Exception:
            try:
                opt_ctrl.invoke()
            except Exception:
                opt_ctrl.click_input()
                moved_cursor = True
        time.sleep(0.15)
        after = ""
        try:
            after = str(ctrl.get_value() or "")
        except Exception:
            try:
                after = str(ctrl.window_text() or "")
            except Exception:
                pass
        verified = (want and want in after.lower()) or (opt_name.lower() in after.lower()) or (after != before and bool(after))
        return {
            "ok": True,
            "verified": verified,
            "pid": self._pid,
            "tier": "shared_pointer" if moved_cursor else "windows_uia",
            "moved_physical_cursor": moved_cursor,
            "name": name,
            "before": before,
            "selected": opt_name,
            "after": after,
        }

    def select_item(self, expected_handle: int, target_id: int) -> dict:
        """Selects a radio/list/tab item using UIA SelectionItemPattern WITHOUT moving the physical mouse."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "disabled": True, "pid": self._pid}
        try:
            if bool(ctrl.iface_value.CurrentIsReadOnly):
                return {"ok": False, "error": f"Target '{name}' is read-only.", "read_only": True, "pid": self._pid, "tier": "windows_uia", "moved_physical_cursor": False}
        except Exception:
            pass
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
            return {"ok": False, "error": f"Target '{name}' is disabled.", "disabled": True, "pid": self._pid}
        try:
            if bool(ctrl.iface_value.CurrentIsReadOnly):
                return {"ok": False, "error": f"Target '{name}' is read-only.", "read_only": True, "pid": self._pid, "tier": "windows_uia", "moved_physical_cursor": False}
        except Exception:
            pass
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
        failed_fields = []
        succeeded_count = 0
        already_matched_count = 0
        skipped_disabled_count = 0
        skipped_readonly_count = 0
        text_batch_count = 0
        special_controls_count = 0
        all_ok = True
        all_ver = True

        # Phase 1: Batch text inputs (Edit / Document) before special controls.
        text_items = []
        special_items = []
        for idx, item in enumerate(fields):
            tid = int(item.get("target_id", -1))
            entry = self._last_map.get(tid)
            role = (entry[0].element_info.control_type or "").lower() if entry else ""
            if role in ("edit", "document"):
                text_items.append((idx, item))
            else:
                special_items.append((idx, item))

        for idx, item in text_items + special_items:
            tid = int(item.get("target_id", -1))
            val = item.get("value")
            if tid not in self._last_map:
                all_ok = False
                all_ver = False
                err = {"target_id": tid, "ok": False, "error": "Control ID missing or stale", "fallback_needed": True}
                results.append(err)
                failed_fields.append(err)
                if idx == 0:
                    return {
                        "ok": False,
                        "verified": False,
                        "aborted_on_first_field": True,
                        "pid": self._pid,
                        "tier": "windows_uia",
                        "moved_physical_cursor": False,
                        "text_batch_count": text_batch_count,
                        "special_controls_count": special_controls_count,
                        "skipped_disabled_count": skipped_disabled_count,
                        "skipped_readonly_count": skipped_readonly_count,
                        "succeeded_count": 0,
                        "already_matched_count": 0,
                        "failed_fields": failed_fields,
                        "results": results,
                    }
                continue
            ctrl, name, _bounds, enabled = self._last_map[tid]
            role = (ctrl.element_info.control_type or "").lower()
            if not enabled:
                skipped_disabled_count += 1
                results.append({"target_id": tid, "name": name, "role": role, "ok": False, "skipped": True, "reason": "disabled", "verified": False})
                continue
            # Check ValuePattern read-only state before attempting writes!
            is_ro = False
            if role in ("edit", "document"):
                try:
                    is_ro = bool(ctrl.iface_value.CurrentIsReadOnly)
                except Exception:
                    is_ro = False
            if is_ro:
                skipped_readonly_count += 1
                results.append({"target_id": tid, "name": name, "role": role, "ok": False, "skipped": True, "reason": "read_only", "verified": False})
                continue

            if role in ("edit", "document"):
                text_batch_count += 1
            else:
                special_controls_count += 1

            already_matched = False
            if role == "checkbox":
                desired = val if isinstance(val, bool) else (str(val).strip().lower() in ("true", "1", "yes", "checked", "on"))
                r = self.toggle(expected_handle, tid, desired_state=desired)
            elif role in ("radiobutton", "listitem", "tabitem"):
                r = self.select_item(expected_handle, tid)
            elif role == "slider":
                r = self.set_range_value(expected_handle, tid, float(val))
            elif role == "combobox":
                r = self.select_dropdown_option(expected_handle, tid, option_text=str(val if val is not None else ""))
            else:
                want_s = str(val if val is not None else "")
                cur_s = ""
                try:
                    cur_s = str(ctrl.get_value())
                except Exception:
                    pass
                if want_s and cur_s == want_s:
                    already_matched = True
                    r = {"ok": True, "verified": True, "actual": cur_s}
                else:
                    r = self.set_value(expected_handle, tid, want_s)
            ok = bool(r.get("ok"))
            ver = bool(r.get("verified"))
            if already_matched:
                already_matched_count += 1
            if ok and ver:
                succeeded_count += 1
            else:
                if not ok:
                    all_ok = False
                if not ver:
                    all_ver = False
                failed_fields.append({
                    "target_id": tid,
                    "name": name,
                    "role": role,
                    "ok": ok,
                    "verified": ver,
                    "error": r.get("error", "readback mismatch"),
                    "fallback_needed": True,
                })
            results.append({
                "target_id": tid,
                "name": name,
                "role": role,
                "ok": ok,
                "verified": ver,
                "already_matched": already_matched,
                "actual": r.get("actual", ""),
            })
        return {
            "ok": all_ok and len(failed_fields) == 0,
            "verified": all_ok and all_ver and len(failed_fields) == 0,
            "pid": self._pid,
            "tier": "windows_uia",
            "moved_physical_cursor": False,
            "text_batch_count": text_batch_count,
            "special_controls_count": special_controls_count,
            "skipped_disabled_count": skipped_disabled_count,
            "skipped_readonly_count": skipped_readonly_count,
            "succeeded_count": succeeded_count,
            "already_matched_count": already_matched_count,
            "failed_fields": failed_fields,
            "results": results,
        }

    def set_range_value(self, expected_handle: int, target_id: int, value: float) -> dict:
        """Sets a numeric slider/spinner control via UIA RangeValuePattern first, then
        calibrated track-drag + readback verification if direct SetValue is unsupported."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "pid": self._pid}
        rv = None
        min_v, max_v, before = 0.0, 100.0, 0.0
        try:
            rv = ctrl.iface_range_value
            before = float(rv.CurrentValue)
            min_v = float(rv.CurrentMinimum)
            max_v = float(rv.CurrentMaximum)
        except Exception:
            pass
        clamped = max(min_v, min(max_v, float(value)))
        if rv is not None:
            try:
                rv.SetValue(clamped)
                after = float(rv.CurrentValue)
                if abs(after - clamped) <= max(1e-3, (max_v - min_v) * 0.01):
                    return {
                        "ok": True,
                        "verified": True,
                        "method": "range_value_pattern",
                        "pid": self._pid,
                        "tier": "windows_uia",
                        "moved_physical_cursor": False,
                        "name": name,
                        "before": before,
                        "target": clamped,
                        "after": after,
                    }
            except Exception:
                pass
        # Fallback: calibrated track drag (detect horizontal vs vertical orientation & read back!)
        l, t, r, b = bounds
        w = max(1, r - l)
        h = max(1, b - t)
        ratio = (clamped - min_v) / max(1e-6, (max_v - min_v))
        horizontal = w >= h
        try:
            import ctypes as _ct
            if horizontal:
                cur_ratio = (before - min_v) / max(1e-6, (max_v - min_v))
                sx = int(round(l + cur_ratio * w))
                ex = int(round(l + ratio * w))
                sy = ey = int(round((t + b) * 0.5))
            else:
                cur_ratio = (before - min_v) / max(1e-6, (max_v - min_v))
                sx = ex = int(round((l + r) * 0.5))
                sy = int(round(b - cur_ratio * h))
                ey = int(round(b - ratio * h))
            _ct.windll.user32.SetCursorPos(sx, sy)
            time.sleep(0.04)
            _ct.windll.user32.mouse_event(0x0002, 0, 0, 0, 0)  # LEFTDOWN
            for i in range(1, 11):
                ix = int(round(sx + (ex - sx) * (i / 10.0)))
                iy = int(round(sy + (ey - sy) * (i / 10.0)))
                _ct.windll.user32.SetCursorPos(ix, iy)
                time.sleep(0.015)
            _ct.windll.user32.mouse_event(0x0004, 0, 0, 0, 0)  # LEFTUP
            time.sleep(0.08)
            after = float(rv.CurrentValue) if rv is not None else clamped
            verified = abs(after - clamped) <= max(1.0, (max_v - min_v) * 0.03) if rv is not None else False
            return {
                "ok": True,
                "verified": verified,
                "method": "calibrated_drag",
                "pid": self._pid,
                "tier": "shared_pointer",
                "moved_physical_cursor": True,
                "name": name,
                "before": before,
                "target": clamped,
                "after": after,
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"RangeValue/drag failed on '{name}': {exc}"}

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

    def list_scroll_containers(self) -> dict:
        """Discovers real scrollable containers exposing UIA ScrollPattern in the foreground window."""
        hwnd = self._foreground_hwnd()
        if not hwnd:
            return {"ok": False, "error": "No foreground window.", "pid": self._pid}
        win = self._get_desktop().window(handle=hwnd)
        containers = []
        self._scroll_map = {}
        for ctrl in win.descendants():
            if len(containers) >= 20:
                break
            try:
                sp = ctrl.iface_scroll
                can_v = bool(sp.CurrentVerticallyScrollable)
                can_h = bool(sp.CurrentHorizontallyScrollable)
                if not can_v and not can_h:
                    continue
                info = ctrl.element_info
                r = info.rectangle
                sid = len(containers) + 1
                self._scroll_map[sid] = (ctrl, sp, (info.name or info.control_type or f"Scroll#{sid}"))
                containers.append({
                    "id": sid,
                    "name": (info.name or "").strip()[:60],
                    "role": info.control_type or "",
                    "can_scroll_vert": can_v,
                    "can_scroll_horiz": can_h,
                    "vert_pct": round(float(sp.CurrentVerticalScrollPercent), 1) if can_v else -1.0,
                    "horiz_pct": round(float(sp.CurrentHorizontalScrollPercent), 1) if can_h else -1.0,
                    "bounds": [r.left, r.top, r.right, r.bottom],
                })
            except Exception:
                continue
        return {"ok": True, "pid": self._pid, "handle": hwnd, "count": len(containers), "containers": containers}

    def scroll_container(self, target_id: int, direction: str = "down", amount: int = 1) -> dict:
        """Scrolls a discovered ScrollPattern container and verifies actual percent change."""
        if not hasattr(self, "_scroll_map") or target_id not in self._scroll_map:
            self.list_scroll_containers()
        if not hasattr(self, "_scroll_map") or target_id not in self._scroll_map:
            return {"ok": False, "error": f"Scroll container #{target_id} not found.", "pid": self._pid}
        _ctrl, sp, name = self._scroll_map[target_id]
        # ScrollAmount enum: LargeDecrement=0, SmallDecrement=1, NoAmount=2, LargeIncrement=3, SmallIncrement=4
        d = direction.strip().lower()
        h_amt, v_amt = 2, 2
        if d == "down":
            v_amt = 3 if amount >= 2 else 4
        elif d == "up":
            v_amt = 0 if amount >= 2 else 1
        elif d == "right":
            h_amt = 3 if amount >= 2 else 4
        elif d == "left":
            h_amt = 0 if amount >= 2 else 1
        try:
            before_v = float(sp.CurrentVerticalScrollPercent)
            before_h = float(sp.CurrentHorizontalScrollPercent)
            sp.Scroll(h_amt, v_amt)
            time.sleep(0.12)
            after_v = float(sp.CurrentVerticalScrollPercent)
            after_h = float(sp.CurrentHorizontalScrollPercent)
            moved = abs(after_v - before_v) > 0.1 or abs(after_h - before_h) > 0.1
            return {
                "ok": True,
                "verified": moved,
                "moved": moved,
                "pid": self._pid,
                "name": name,
                "before_v": round(before_v, 1),
                "after_v": round(after_v, 1),
                "before_h": round(before_h, 1),
                "after_h": round(after_h, 1),
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"ScrollPattern failed on '{name}': {exc}"}

    def find_and_reveal(self, query: str, max_scrolls: int = 6) -> dict:
        """Discovers a UI control EVEN IF OFF-SCREEN (below the fold!), scrolls it into view
        using ScrollItemPattern or enclosing ScrollPattern containers, and returns fresh bounds."""
        hwnd = self._foreground_hwnd()
        if not hwnd:
            return {"ok": False, "error": "No foreground window.", "pid": self._pid}
        want = str(query or "").strip().lower()
        if not want:
            return {"ok": False, "error": "find_and_reveal requires non-empty `query`.", "pid": self._pid}
        win = self._get_desktop().window(handle=hwnd)

        def find_match():
            exact = None
            partial = None
            for ctrl in win.descendants():
                try:
                    info = ctrl.element_info
                    ct = info.control_type or ""
                    if ct not in INTERACTIVE_TYPES:
                        continue
                    nm = (info.name or "").strip()
                    aid = (getattr(info, "automation_id", None) or "").strip()
                    low_nm = nm.lower()
                    if low_nm == want or aid.lower() == want:
                        exact = (ctrl, nm or aid, ct)
                        break
                    if partial is None and (want in low_nm or want in aid.lower()):
                        partial = (ctrl, nm or aid, ct)
                except Exception:
                    continue
            return exact or partial

        scrolled = False
        scroll_steps = 0
        match = find_match()
        if match is None:
            # Explore scrollable containers step-by-step until target appears or no new content reveals.
            sc = self.list_scroll_containers()
            for cont in sc.get("containers", []):
                if not cont.get("can_scroll_vert"):
                    continue
                cid = cont["id"]
                no_move_streak = 0
                prev_v = cont.get("vert_pct", -1.0)
                for step_idx in range(max(1, min(int(max_scrolls), 10))):
                    # Use controlled smaller increment after initial large jumps to avoid overshooting.
                    amt = 2 if step_idx < 3 else 1
                    sr = self.scroll_container(cid, "down", amt)
                    scroll_steps += 1
                    after_v = sr.get("after_v", prev_v)
                    if not sr.get("moved") or abs(after_v - prev_v) <= 0.1:
                        no_move_streak += 1
                        if no_move_streak >= 1:
                            break
                    else:
                        no_move_streak = 0
                    prev_v = after_v
                    scrolled = True
                    match = find_match()
                    if match is not None:
                        break
                    # Stop cleanly at bottom boundary instead of repeating ineffective scrolls.
                    if after_v >= 99.5:
                        break
                if match is not None:
                    break
        if match is None:
            return {
                "ok": False,
                "pid": self._pid,
                "scrolled": scrolled,
                "scroll_steps": scroll_steps,
                "error": f"Target '{query}' not found even after exploring scrollable containers ({scroll_steps} step(s)).",
            }
        ctrl, name, ctype = match
        # Ensure off-screen control is scrolled into view!
        offscreen_before = False
        try:
            offscreen_before = bool(ctrl.element_info.element.CurrentIsOffscreen)
        except Exception:
            pass
        if offscreen_before:
            try:
                ctrl.iface_scroll_item.ScrollIntoView()
                scrolled = True
                time.sleep(0.15)
            except Exception:
                pass
        r = ctrl.element_info.rectangle
        enabled = True
        try:
            enabled = bool(ctrl.is_enabled())
        except Exception:
            pass
        self._last_handle = hwnd
        eid = max(self._last_map.keys(), default=0) + 1
        bounds = [r.left, r.top, r.right, r.bottom]
        self._last_map[eid] = (ctrl, name, bounds, enabled)
        return {
            "ok": True,
            "verified": True,
            "pid": self._pid,
            "handle": hwnd,
            "id": eid,
            "name": name,
            "role": ctype,
            "enabled": enabled,
            "bounds": bounds,
            "was_offscreen": offscreen_before,
            "scrolled": scrolled,
            "scroll_steps": scroll_steps,
        }

    def keyboard_activate(self, expected_handle: int, target_id: int) -> dict:
        """Method D fallback: focuses the target control and presses Enter/Space via SendInput."""
        if expected_handle != self._last_handle or target_id not in self._last_map:
            return {"ok": False, "error": "Invalid or stale UI target ID.", "pid": self._pid}
        ctrl, name, _bounds, enabled = self._last_map[target_id]
        if not enabled:
            return {"ok": False, "error": f"Target '{name}' is disabled.", "disabled": True, "pid": self._pid}
        try:
            if bool(ctrl.iface_value.CurrentIsReadOnly):
                return {"ok": False, "error": f"Target '{name}' is read-only.", "read_only": True, "pid": self._pid, "tier": "windows_uia", "moved_physical_cursor": False}
        except Exception:
            pass
        try:
            ctrl.set_focus()
            time.sleep(0.08)
            role = (ctrl.element_info.control_type or "").lower()
            vk = 0x20 if role in ("checkbox", "radiobutton", "togglebutton") else 0x0D  # Space or Enter
            class KEYBDINPUT(ctypes.Structure):
                _fields_ = [("wVk", ctypes.c_ushort), ("wScan", ctypes.c_ushort), ("dwFlags", ctypes.c_ulong), ("time", ctypes.c_ulong), ("dwExtraInfo", ctypes.c_size_t)]
            class U(ctypes.Union):
                _fields_ = [("ki", KEYBDINPUT), ("pad", ctypes.c_ubyte * 32)]
            class INPUT(ctypes.Structure):
                _fields_ = [("type", ctypes.c_ulong), ("u", U)]
            arr = (INPUT * 2)()
            arr[0].type = 1; arr[0].u.ki.wVk = vk; arr[0].u.ki.dwFlags = 0
            arr[1].type = 1; arr[1].u.ki.wVk = vk; arr[1].u.ki.dwFlags = 2
            ctypes.windll.user32.SendInput(2, arr, ctypes.sizeof(INPUT))
            return {
                "ok": True,
                "verified": True,
                "pid": self._pid,
                "tier": "keyboard",
                "moved_physical_cursor": False,
                "name": name,
                "key": "space" if vk == 0x20 else "enter",
            }
        except Exception as exc:
            return {"ok": False, "pid": self._pid, "error": f"Keyboard activation failed on '{name}': {exc}"}

    def _element_patterns(self, ctrl) -> list:
        pats = []
        for label, attr in (
            ("Invoke", "iface_invoke"),
            ("Value", "iface_value"),
            ("RangeValue", "iface_range_value"),
            ("Toggle", "iface_toggle"),
            ("SelectionItem", "iface_selection_item"),
            ("ExpandCollapse", "iface_expand_collapse"),
            ("Scroll", "iface_scroll"),
            ("ScrollItem", "iface_scroll_item"),
        ):
            try:
                _ = getattr(ctrl, attr)
                pats.append(label)
            except Exception:
                pass
        return pats

    def _find_scroll_ancestor(self, ctrl):
        cur = ctrl
        for _ in range(10):
            try:
                cur = cur.parent()
                if cur is None:
                    break
                sp = cur.iface_scroll
                if sp.CurrentVerticallyScrollable or sp.CurrentHorizontallyScrollable:
                    return cur, sp
            except Exception:
                continue
        return None, None

    def inspect_hierarchy(self, max_nodes: int = 80) -> dict:
        """Returns structured application understanding: window bounds, scroll containers,
        off-screen/clipped controls, states, and supported UIA patterns."""
        hwnd = self._foreground_hwnd()
        if not hwnd:
            return {"ok": False, "error": "No foreground window.", "pid": self._pid}
        win = self._get_desktop().window(handle=hwnd)
        wr = win.rectangle()
        nodes = []
        scroll_containers = []
        for ctrl in win.descendants():
            if len(nodes) >= max_nodes:
                break
            try:
                info = ctrl.element_info
                ct = info.control_type or ""
                nm = (info.name or "").strip()
                aid = (getattr(info, "automation_id", None) or "").strip()
                r = info.rectangle
                off = False
                try:
                    off = bool(info.element.CurrentIsOffscreen)
                except Exception:
                    pass
                clipped = off or (r.width() == 0 and r.height() == 0) or (
                    r.top < wr.top or r.bottom > wr.bottom or r.left < wr.left or r.right > wr.right
                )
                is_scroll = False
                vpct = None
                try:
                    sp = ctrl.iface_scroll
                    if sp.CurrentVerticallyScrollable or sp.CurrentHorizontallyScrollable:
                        is_scroll = True
                        vpct = round(float(sp.CurrentVerticalScrollPercent), 1)
                        scroll_containers.append({
                            "name": nm[:60],
                            "automation_id": aid[:60],
                            "role": ct,
                            "vert_pct": vpct,
                            "bounds": [r.left, r.top, r.right, r.bottom],
                        })
                except Exception:
                    pass
                if ct in INTERACTIVE_TYPES or ct == "Text" or is_scroll:
                    if not nm and not aid and not is_scroll:
                        continue
                    en = True
                    try:
                        en = bool(ctrl.is_enabled())
                    except Exception:
                        pass
                    nodes.append({
                        "role": ct,
                        "name": nm[:80],
                        "automation_id": aid[:60],
                        "enabled": en,
                        "offscreen": off,
                        "clipped": clipped,
                        "scrollable": is_scroll,
                        "vert_pct": vpct,
                        "bounds": [r.left, r.top, r.right, r.bottom],
                        "patterns": self._element_patterns(ctrl) if ct in INTERACTIVE_TYPES else [],
                    })
            except Exception:
                continue
        return {
            "ok": True,
            "pid": self._pid,
            "window": (win.window_text() or "").strip(),
            "handle": hwnd,
            "window_rect": [wr.left, wr.top, wr.right, wr.bottom],
            "scroll_container_count": len(scroll_containers),
            "scroll_containers": scroll_containers,
            "node_count": len(nodes),
            "nodes": nodes,
        }

    def _card_text_snapshot(self, container) -> list:
        vals = []
        try:
            for d in container.descendants():
                try:
                    nm = (d.element_info.name or "").strip()
                    if nm and len(nm) <= 90 and nm not in vals:
                        vals.append(nm)
                    if len(vals) >= 12:
                        break
                except Exception:
                    continue
        except Exception:
            pass
        return vals

    def act_in_context(
        self,
        context_query: str,
        target_query: str,
        action: str = "invoke",
        max_scrolls: int = 8,
    ) -> dict:
        """Universal container-scoped spatial navigation & verified execution!
        Finds the smallest enclosing card/row/item containing `context_query` (e.g. '5 min',
        'Wi-Fi', 'report.pdf') AND an interactive control matching `target_query` (e.g. 'Start',
        'Pause', 'Toggle', 'Delete'), EVEN IF OFF-SCREEN OR CLIPPED (including r=[0,0,0,0]!).
        Scrolls its owning ScrollPattern container / ScrollIntoView, re-acquires fresh bounds,
        executes via multi-method fallback (UIA -> Keyboard -> Mouse), and verifies state change
        inside that exact same card! Zero app-specific hardcoding."""
        t0 = time.perf_counter()
        hwnd = self._foreground_hwnd()
        if not hwnd:
            return {"ok": False, "lifecycle": "failed", "error": "No foreground window.", "pid": self._pid}
        ctx_q = str(context_query or "").strip().lower()
        tgt_q = str(target_query or "").strip().lower()
        if not ctx_q or not tgt_q:
            return {"ok": False, "lifecycle": "failed", "error": "act_in_context requires both `context` and `target`.", "pid": self._pid}

        win = self._get_desktop().window(handle=hwnd)
        wr = win.rectangle()

        def locate_card_and_target():
            # Step 1: Locate all elements matching `context_query` (INCLUDING offscreen & zero-rect!)
            ctx_hits = []
            for el in win.descendants():
                try:
                    info = el.element_info
                    nm = (info.name or "").strip()
                    aid = (getattr(info, "automation_id", None) or "").strip()
                    low_nm = nm.lower()
                    if ctx_q == low_nm or ctx_q in low_nm or ctx_q == aid.lower():
                        ctx_hits.append((0 if low_nm == ctx_q else 1, el, nm or aid))
                except Exception:
                    continue
            ctx_hits.sort(key=lambda x: x[0])

            # Step 2: Walk up parents from each context match to find the smallest enclosing
            # container holding BOTH context_query AND an interactive control matching target_query!
            # Avoid matching the root window / huge scroll viewer containing ALL cards!
            for _prio, ctx_el, ctx_name in ctx_hits:
                cur = ctx_el
                for depth in range(6):
                    try:
                        cur = cur.parent()
                        if cur is None:
                            break
                        cur_info = cur.element_info
                        if cur_info.control_type in ("Window", "Document"):
                            break
                        # Do NOT walk up past a ScrollViewer (that would span multiple sibling cards!)
                        is_scroll_root = False
                        try:
                            sp = cur.iface_scroll
                            if sp.CurrentVerticallyScrollable:
                                is_scroll_root = True
                        except Exception:
                            pass
                        if is_scroll_root:
                            break
                        matches = []
                        for child in cur.descendants():
                            try:
                                ci = child.element_info
                                ct = ci.control_type or ""
                                if ct not in INTERACTIVE_TYPES:
                                    continue
                                cn = (ci.name or "").strip()
                                ca = (getattr(ci, "automation_id", None) or "").strip()
                                cl = cn.lower()
                                if tgt_q == cl or tgt_q in cl or tgt_q == ca.lower():
                                    matches.append((0 if cl == tgt_q else 1, child, cn or ca, ct))
                            except Exception:
                                continue
                        if matches:
                            matches.sort(key=lambda x: x[0])
                            # Prefer a card that does NOT contain multiple distinct cards (matches <= 3)
                            if len(matches) <= 3 or depth <= 2:
                                return cur, ctx_name, matches[0][1], matches[0][2], matches[0][3]
                    except Exception:
                        continue
            return None

        located = locate_card_and_target()
        if located is None:
            return {
                "ok": False,
                "lifecycle": "failed",
                "error": f"Could not find control matching '{target_query}' inside any container matching '{context_query}'.",
                "pid": self._pid,
                "elapsed_ms": int((time.perf_counter() - t0) * 1000),
            }

        card_el, ctx_name, tgt_el, tgt_name, tgt_role = located
        before_texts = self._card_text_snapshot(card_el)
        before_offscreen = False
        try:
            before_offscreen = bool(tgt_el.element_info.element.CurrentIsOffscreen)
        except Exception:
            pass
        br = tgt_el.element_info.rectangle
        before_clipped = before_offscreen or br.width() == 0 or br.height() == 0 or br.top < wr.top or br.bottom > wr.bottom
        before_bounds = [br.left, br.top, br.right, br.bottom]

        # Step 3: Navigate into view if off-screen or clipped!
        scrolled = False
        scroll_steps = 0
        scroll_name = ""
        if before_clipped:
            # First try native UIA ScrollItemPattern on the target (or card context element).
            for cand in (tgt_el, card_el):
                try:
                    cand.iface_scroll_item.ScrollIntoView()
                    scrolled = True
                    scroll_steps += 1
                    time.sleep(0.22)
                    break
                except Exception:
                    continue
            # Check if still clipped/offscreen; if so, scroll the OWNING ScrollPattern ancestor!
            try:
                still_off = bool(tgt_el.element_info.element.CurrentIsOffscreen)
            except Exception:
                still_off = False
            rr = tgt_el.element_info.rectangle
            if still_off or rr.width() == 0 or rr.height() == 0 or rr.top < wr.top or rr.bottom > wr.bottom:
                sc_el, sp = self._find_scroll_ancestor(card_el)
                if sp is not None:
                    try:
                        scroll_name = (sc_el.element_info.automation_id or sc_el.element_info.name or sc_el.element_info.control_type or "")
                    except Exception:
                        scroll_name = "scroll_container"
                    for _ in range(max(1, min(int(max_scrolls), 10))):
                        try:
                            bv = float(sp.CurrentVerticalScrollPercent)
                            sp.Scroll(2, 3)  # NoAmount horizontal, LargeIncrement vertical down
                            scroll_steps += 1
                            scrolled = True
                            time.sleep(0.20)
                            av = float(sp.CurrentVerticalScrollPercent)
                            re_loc = locate_card_and_target()
                            if re_loc is not None:
                                card_el, ctx_name, tgt_el, tgt_name, tgt_role = re_loc
                                rr = tgt_el.element_info.rectangle
                                try:
                                    off_now = bool(tgt_el.element_info.element.CurrentIsOffscreen)
                                except Exception:
                                    off_now = False
                                if not off_now and rr.width() > 0 and rr.height() > 0 and rr.top >= wr.top and rr.bottom <= wr.bottom:
                                    break
                            if abs(av - bv) < 0.2:
                                break
                        except Exception:
                            break

        # Re-acquire fresh reference & bounds before acting!
        re_final = locate_card_and_target()
        if re_final is not None:
            card_el, ctx_name, tgt_el, tgt_name, tgt_role = re_final
        fr = tgt_el.element_info.rectangle
        after_scroll_bounds = [fr.left, fr.top, fr.right, fr.bottom]
        enabled = True
        try:
            enabled = bool(tgt_el.is_enabled())
        except Exception:
            pass
        if not enabled:
            return {
                "ok": False,
                "lifecycle": "blocked",
                "error": f"Control '{tgt_name}' inside '{ctx_name}' is disabled.",
                "context": ctx_name,
                "target": tgt_name,
                "scrolled": scrolled,
                "pid": self._pid,
                "elapsed_ms": int((time.perf_counter() - t0) * 1000),
            }

        # Step 4: Execute using genuinely different methods (UIA Semantic -> Keyboard -> Calibrated Mouse)!
        attempts = []
        method_used = ""
        dispatched = False
        act_low = str(action or "invoke").strip().lower()
        for method_name in ("uia_semantic", "keyboard", "mouse"):
            if method_name == "uia_semantic":
                ok_try = False
                detail = ""
                order = ("toggle", "select", "invoke") if act_low == "toggle" else ("invoke", "select", "toggle")
                for m in order:
                    try:
                        fn = getattr(tgt_el, m, None)
                        if callable(fn):
                            fn()
                            ok_try = True
                            detail = f"UIA {m}()"
                            break
                    except Exception as exc:
                        detail = str(exc)
                attempts.append({"method": method_name, "ok": ok_try, "detail": detail})
                if ok_try:
                    method_used = method_name
                    dispatched = True
                    break
            elif method_name == "keyboard":
                try:
                    tgt_el.set_focus()
                    time.sleep(0.08)
                    vk = 0x20 if tgt_role in ("CheckBox", "RadioButton", "ToggleButton") else 0x0D
                    class KEYBDINPUT(ctypes.Structure):
                        _fields_ = [("wVk", ctypes.c_ushort), ("wScan", ctypes.c_ushort), ("dwFlags", ctypes.c_ulong), ("time", ctypes.c_ulong), ("dwExtraInfo", ctypes.c_size_t)]
                    class U(ctypes.Union):
                        _fields_ = [("ki", KEYBDINPUT), ("pad", ctypes.c_ubyte * 32)]
                    class INPUT(ctypes.Structure):
                        _fields_ = [("type", ctypes.c_ulong), ("u", U)]
                    arr = (INPUT * 2)()
                    arr[0].type = 1; arr[0].u.ki.wVk = vk; arr[0].u.ki.dwFlags = 0
                    arr[1].type = 1; arr[1].u.ki.wVk = vk; arr[1].u.ki.dwFlags = 2
                    ctypes.windll.user32.SendInput(2, arr, ctypes.sizeof(INPUT))
                    attempts.append({"method": method_name, "ok": True, "detail": f"focus+{'Space' if vk==0x20 else 'Enter'}"})
                    method_used = method_name
                    dispatched = True
                    break
                except Exception as exc:
                    attempts.append({"method": method_name, "ok": False, "detail": str(exc)})
            elif method_name == "mouse":
                if fr.width() > 0 and fr.height() > 0:
                    try:
                        tgt_el.click_input()
                        attempts.append({"method": method_name, "ok": True, "detail": f"click_input({after_scroll_bounds})"})
                        method_used = method_name
                        dispatched = True
                        break
                    except Exception as exc:
                        attempts.append({"method": method_name, "ok": False, "detail": str(exc)})
                else:
                    attempts.append({"method": method_name, "ok": False, "detail": f"Target bounds invalid: {after_scroll_bounds}"})

        if not dispatched:
            return {
                "ok": False,
                "lifecycle": "failed",
                "error": f"All interaction methods failed for '{tgt_name}' inside '{ctx_name}'.",
                "attempts": attempts,
                "scrolled": scrolled,
                "scroll_steps": scroll_steps,
                "pid": self._pid,
                "elapsed_ms": int((time.perf_counter() - t0) * 1000),
            }

        # Step 5: Re-observe the EXACT SAME card to verify real state transition (NO hallucinated success!)
        time.sleep(0.55)
        after_texts = self._card_text_snapshot(card_el)
        state_changed = (after_texts != before_texts)
        if not state_changed:
            time.sleep(0.75)
            after_texts = self._card_text_snapshot(card_el)
            state_changed = (after_texts != before_texts)

        return {
            "ok": True,
            "verified": state_changed,
            "lifecycle": "verified" if state_changed else "dispatched",
            "state_changed": state_changed,
            "method_used": method_used,
            "moved_physical_cursor": method_used == "mouse",
            "tier": "shared_pointer" if method_used == "mouse" else ("keyboard" if method_used == "keyboard" else "windows_uia"),
            "context": ctx_name,
            "target": tgt_name,
            "role": tgt_role,
            "before_bounds": before_bounds,
            "after_scroll_bounds": after_scroll_bounds,
            "before_clipped": before_clipped,
            "scrolled": scrolled,
            "scroll_container": scroll_name,
            "scroll_steps": scroll_steps,
            "before_state": before_texts,
            "after_state": after_texts,
            "attempts": attempts,
            "pid": self._pid,
            "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        }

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
                res = bridge.toggle(int(req.get("handle", 0)), int(req.get("target_id", -1)), req.get("checked"))
            elif cmd == "inspect_dropdown":
                res = bridge.inspect_dropdown(int(req.get("handle", 0)), int(req.get("target_id", -1)))
            elif cmd == "select_dropdown_option":
                res = bridge.select_dropdown_option(
                    int(req.get("handle", 0)),
                    int(req.get("target_id", -1)),
                    str(req.get("option", "")),
                    int(req.get("index", -1)),
                )
            elif cmd == "select":
                res = bridge.select_item(int(req.get("handle", 0)), int(req.get("target_id", -1)))
            elif cmd == "expand_collapse":
                res = bridge.expand_collapse(int(req.get("handle", 0)), int(req.get("target_id", -1)), bool(req.get("expand", True)))
            elif cmd == "set_range_value":
                res = bridge.set_range_value(int(req.get("handle", 0)), int(req.get("target_id", -1)), float(req.get("value", 0.0)))
            elif cmd == "fill_file_dialog":
                res = bridge.fill_file_dialog(str(req.get("file_path", "")))
            elif cmd == "list_scroll_containers":
                res = bridge.list_scroll_containers()
            elif cmd == "scroll_container":
                res = bridge.scroll_container(int(req.get("target_id", 1)), str(req.get("direction", "down")), int(req.get("amount", 1)))
            elif cmd == "find_and_reveal":
                res = bridge.find_and_reveal(str(req.get("query", "")), int(req.get("max_scrolls", 6)))
            elif cmd == "keyboard_activate":
                res = bridge.keyboard_activate(int(req.get("handle", 0)), int(req.get("target_id", -1)))
            elif cmd == "inspect_hierarchy":
                res = bridge.inspect_hierarchy(int(req.get("max_nodes", 80)))
            elif cmd == "act_in_context":
                res = bridge.act_in_context(
                    str(req.get("context", "")),
                    str(req.get("target", "")),
                    str(req.get("action", "invoke")),
                    int(req.get("max_scrolls", 8)),
                )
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
