"""
Lightweight Chrome DevTools Protocol (CDP) browser adapter for SkyDesk.
Uses Python stdlib `urllib.request` + already-installed `websockets` (zero Playwright/Chromium download).

Fallback hierarchy: CDP (when debug port is reachable) -> UIA -> Win32 -> Tier 2 Vision.
Does NOT kill or modify the user's personal browser profile.

CLI JSON mode:
  python cdp_bridge.py '{"cmd":"detect","port":9222}'
  python cdp_bridge.py '{"cmd":"navigate","url":"http://127.0.0.1:8080/"}'
  python cdp_bridge.py '{"cmd":"inspect"}'
  python cdp_bridge.py '{"cmd":"click","selector":"#btn"}'   (or {"text":"Submit"})
  python cdp_bridge.py '{"cmd":"fill","selector":"#name","value":"SkyDesk"}'
  python cdp_bridge.py '{"cmd":"wait_for","selector":"#result","contains":"OK","timeout_ms":4000}'
"""

import asyncio
import json
import os
import sys
import urllib.request
import urllib.error


DEFAULT_PORT = int(os.environ.get("SKYDESK_CDP_PORT", "9222"))


def _http_get_json(url: str, timeout: float = 1.5):
    req = urllib.request.Request(url, headers={"User-Agent": "SkyDesk-CDP/1.0"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def detect(port: int = DEFAULT_PORT) -> dict:
    try:
        ver = _http_get_json(f"http://127.0.0.1:{port}/json/version", timeout=0.9)
        tabs = _http_get_json(f"http://127.0.0.1:{port}/json/list", timeout=0.9)
        pages = [
            {
                "id": t.get("id", ""),
                "title": (t.get("title") or "")[:120],
                "url": t.get("url", ""),
                "type": t.get("type", ""),
            }
            for t in tabs
            if t.get("type") == "page"
        ]
        return {
            "ok": True,
            "method": "cdp",
            "port": port,
            "browser": ver.get("Browser", "unknown"),
            "tabs": pages,
        }
    except Exception as exc:
        return {
            "ok": False,
            "method": "cdp",
            "port": port,
            "error": (
                f"No CDP browser reachable on 127.0.0.1:{port} ({exc}). "
                f"Launch Edge/Chrome with --remote-debugging-port={port} to enable direct DOM control; "
                "falling back to UIA/Win32."
            ),
        }


def _pick_page_ws(port: int, tab_id: str | None = None) -> tuple[str, dict]:
    tabs = _http_get_json(f"http://127.0.0.1:{port}/json/list", timeout=1.5)
    pages = [t for t in tabs if t.get("type") == "page" and t.get("webSocketDebuggerUrl")]
    if not pages:
        raise RuntimeError(f"No inspectable browser page tabs found on port {port}.")
    if tab_id:
        for p in pages:
            if p.get("id") == tab_id:
                return p["webSocketDebuggerUrl"], p
    # Prefer a real http/https page over internal edge:// or chrome:// tabs.
    for p in pages:
        u = (p.get("url") or "").lower()
        if u.startswith("http://") or u.startswith("https://"):
            return p["webSocketDebuggerUrl"], p
    return pages[0]["webSocketDebuggerUrl"], pages[0]


async def _cdp_eval(ws_url: str, expression: str, timeout: float = 5.0):
    import websockets

    async with websockets.connect(ws_url, open_timeout=2.5, close_timeout=1.0, max_size=4 * 1024 * 1024) as ws:
        await ws.send(json.dumps({"id": 1, "method": "Runtime.enable"}))
        # Drain until reply 1
        while True:
            msg = json.loads(await asyncio.wait_for(ws.recv(), timeout=timeout))
            if msg.get("id") == 1:
                break
        await ws.send(
            json.dumps(
                {
                    "id": 2,
                    "method": "Runtime.evaluate",
                    "params": {
                        "expression": expression,
                        "returnByValue": True,
                        "awaitPromise": True,
                    },
                }
            )
        )
        while True:
            msg = json.loads(await asyncio.wait_for(ws.recv(), timeout=timeout))
            if msg.get("id") == 2:
                if "error" in msg:
                    raise RuntimeError(str(msg["error"]))
                res = msg.get("result", {})
                if "exceptionDetails" in res:
                    exc = res["exceptionDetails"]
                    raise RuntimeError(exc.get("text", "JS exception"))
                return res.get("result", {}).get("value")


async def _cdp_navigate(ws_url: str, target_url: str, timeout: float = 8.0) -> dict:
    import websockets

    async with websockets.connect(ws_url, open_timeout=2.5, close_timeout=1.0, max_size=4 * 1024 * 1024) as ws:
        await ws.send(json.dumps({"id": 1, "method": "Page.enable"}))
        while True:
            msg = json.loads(await asyncio.wait_for(ws.recv(), timeout=3.0))
            if msg.get("id") == 1:
                break

        await ws.send(json.dumps({"id": 2, "method": "Page.navigate", "params": {"url": target_url}}))
        nav_err = None
        loaded = False
        deadline = asyncio.get_event_loop().time() + timeout
        while asyncio.get_event_loop().time() < deadline:
            rem = max(0.1, deadline - asyncio.get_event_loop().time())
            try:
                msg = json.loads(await asyncio.wait_for(ws.recv(), timeout=rem))
            except asyncio.TimeoutError:
                break
            if msg.get("id") == 2:
                nav_err = msg.get("result", {}).get("errorText")
                if nav_err:
                    return {"ok": False, "method": "cdp", "error": f"Navigation failed: {nav_err}"}
            if msg.get("method") == "Page.loadEventFired":
                loaded = True
                break

        await ws.send(
            json.dumps(
                {
                    "id": 3,
                    "method": "Runtime.evaluate",
                    "params": {"expression": "({url: location.href, title: document.title})", "returnByValue": True},
                }
            )
        )
        info = {"url": "", "title": ""}
        while asyncio.get_event_loop().time() < deadline + 2.0:
            try:
                msg = json.loads(await asyncio.wait_for(ws.recv(), timeout=2.0))
                if msg.get("id") == 3:
                    info = msg.get("result", {}).get("result", {}).get("value") or info
                    break
            except Exception:
                break
        return {
            "ok": True,
            "method": "cdp",
            "verified": loaded or bool(info.get("url")),
            "load_event": loaded,
            "url": info.get("url", ""),
            "title": info.get("title", ""),
        }


def run_cmd(req: dict) -> dict:
    cmd = (req.get("cmd") or "").strip().lower()
    port = int(req.get("port", DEFAULT_PORT))
    tab_id = req.get("tab_id")

    if cmd == "detect" or cmd == "list_tabs":
        return detect(port)

    if cmd == "close_tab":
        info = detect(port)
        if not info.get("ok"):
            return info
        tabs = info.get("tabs") or []
        want_id = (req.get("tab_id") or "").strip()
        want_url = (req.get("url_contains") or "").strip().lower()
        target = None
        if want_id:
            target = next((t for t in tabs if t.get("id") == want_id), None)
        elif want_url:
            target = next((t for t in tabs if want_url in (t.get("url") or "").lower()), None)
        elif tabs:
            target = tabs[-1]
        if not target:
            return {"ok": False, "method": "cdp", "error": "No matching tab found to close."}
        tid = target["id"]
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/json/close/{tid}", timeout=2.0).read()
        except Exception as exc:
            return {"ok": False, "method": "cdp", "error": f"Failed closing tab {tid}: {exc}"}
        after = detect(port).get("tabs") or []
        verified = not any(t.get("id") == tid for t in after)
        return {
            "ok": True,
            "verified": verified,
            "method": "cdp",
            "tier": "browser_semantic",
            "moved_physical_cursor": False,
            "closed_tab_id": tid,
            "closed_url": target.get("url", ""),
            "remaining_tabs": len(after),
        }

    if cmd == "open_tab":
        url = (req.get("url") or "").strip()
        if not (url.startswith("http://") or url.startswith("https://")):
            return {"ok": False, "method": "cdp", "error": "open_tab only supports http:// or https:// URLs."}
        info = detect(port)
        if not info.get("ok"):
            return info
        norm = lambda u: (u or "").strip().rstrip("/").lower()
        existing = info.get("tabs") or []
        for t in existing:
            if norm(t.get("url")) == norm(url):
                try:
                    urllib.request.urlopen(f"http://127.0.0.1:{port}/json/activate/{t['id']}", timeout=1.5).read()
                except Exception:
                    pass
                return {
                    "ok": True,
                    "method": "cdp",
                    "tier": "browser_semantic",
                    "moved_physical_cursor": False,
                    "already_open": True,
                    "verified": True,
                    "tab_id": t["id"],
                    "url": t.get("url", ""),
                    "title": t.get("title", ""),
                    "tab_count": len(existing),
                }
        before_n = len(existing)
        encoded = urllib.request.quote(url, safe=":/?&=#%+")
        new_req = urllib.request.Request(f"http://127.0.0.1:{port}/json/new?{encoded}", method="PUT")
        try:
            with urllib.request.urlopen(new_req, timeout=3.0) as resp:
                created = json.loads(resp.read().decode("utf-8"))
        except Exception:
            # Fallback GET for older Chromium builds
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/new?{encoded}", timeout=3.0) as resp:
                    created = json.loads(resp.read().decode("utf-8"))
            except Exception as exc:
                return {"ok": False, "method": "cdp", "error": f"Could not create tab: {exc}"}
        after_info = detect(port)
        after_tabs = after_info.get("tabs") or []
        after_n = len(after_tabs)
        verified = after_n == before_n + 1 and any(t.get("id") == created.get("id") for t in after_tabs)
        return {
            "ok": True,
            "method": "cdp",
            "tier": "browser_semantic",
            "moved_physical_cursor": False,
            "already_open": False,
            "verified": verified,
            "tab_id": created.get("id", ""),
            "url": created.get("url", url),
            "title": created.get("title", ""),
            "before_tab_count": before_n,
            "after_tab_count": after_n,
        }

    try:
        ws_url, tab = _pick_page_ws(port, tab_id)
        chosen_tab_id = tab.get("id", "")
    except Exception as exc:
        return {"ok": False, "method": "cdp", "error": str(exc)}

    if cmd == "navigate":
        url = (req.get("url") or "").strip()
        if not (url.startswith("http://") or url.startswith("https://")):
            return {"ok": False, "method": "cdp", "error": "navigate only supports http:// or https:// URLs."}
        res = asyncio.run(_cdp_navigate(ws_url, url, float(req.get("timeout_ms", 8000)) / 1000.0))
        res["tab_id"] = chosen_tab_id
        return res

    if cmd == "inspect_form":
        # Enumerates ALL form controls (including below-the-fold), labels, options, required status,
        # current values, checked states, and validation messages — ZERO physical mouse movement.
        js = """(() => {
            function findLabel(el) {
                if (el.getAttribute('aria-label')) return el.getAttribute('aria-label').trim();
                const lby = el.getAttribute('aria-labelledby');
                if (lby) {
                    const node = document.getElementById(lby);
                    if (node && node.innerText) return node.innerText.trim();
                }
                if (el.id) {
                    const lbl = document.querySelector(`label[for="${CSS.escape(el.id)}"]`);
                    if (lbl && lbl.innerText) return lbl.innerText.trim();
                }
                const wrap = el.closest('label');
                if (wrap && wrap.innerText) return wrap.innerText.trim();
                return (el.placeholder || el.name || el.id || '').trim();
            }
            function selectorFor(el) {
                if (el.id) return '#' + CSS.escape(el.id);
                if (el.name) {
                    const tag = el.tagName.toLowerCase();
                    if (el.type === 'radio' && el.value) {
                        return `${tag}[name="${CSS.escape(el.name)}"][value="${CSS.escape(el.value)}"]`;
                    }
                    return `${tag}[name="${CSS.escape(el.name)}"]`;
                }
                return '';
            }
            const nodes = Array.from(document.querySelectorAll('input,select,textarea'));
            const fields = [];
            const errors = [];
            for (const el of nodes) {
                const type = (el.type || el.tagName).toLowerCase();
                if (type === 'hidden') continue;
                const style = window.getComputedStyle(el);
                if (style.display === 'none' || style.visibility === 'hidden' || el.offsetParent === null) continue;
                const rect = el.getBoundingClientRect();
                const entry = {
                    selector: selectorFor(el),
                    tag: el.tagName.toLowerCase(),
                    type: type,
                    id: el.id || '',
                    name: el.name || '',
                    label: findLabel(el).slice(0, 100),
                    required: !!(el.required || el.getAttribute('aria-required') === 'true'),
                    disabled: !!el.disabled,
                    read_only: !!el.readOnly,
                    min: el.min !== undefined && el.min !== '' ? el.min : undefined,
                    max: el.max !== undefined && el.max !== '' ? el.max : undefined,
                    step: el.step !== undefined && el.step !== '' ? el.step : undefined,
                    value: (typeof el.value === 'string' ? el.value.slice(0, 160) : ''),
                    checked: (type === 'checkbox' || type === 'radio') ? !!el.checked : undefined,
                    below_fold: rect.top > window.innerHeight || rect.bottom < 0,
                    invalid: !el.checkValidity() || el.getAttribute('aria-invalid') === 'true',
                    validation_message: (el.validationMessage || '').slice(0, 160),
                };
                if (el.tagName.toLowerCase() === 'select') {
                    entry.options = Array.from(el.options).slice(0, 30).map(o => ({value: o.value, text: (o.text || '').trim()}));
                }
                if (entry.invalid && entry.validation_message) {
                    errors.push(`${entry.label || entry.selector}: ${entry.validation_message}`);
                }
                fields.push(entry);
            }
            const customErrors = Array.from(document.querySelectorAll('[role="alert"],.error,.validation-error,.invalid-feedback'))
                .map(n => (n.innerText || '').trim())
                .filter(Boolean)
                .slice(0, 10);
            const missingRequired = fields
                .filter(f => f.required && ((f.type === 'checkbox') ? !f.checked : !String(f.value || '').trim()))
                .map(f => f.label || f.selector);
            return {
                url: location.href,
                title: document.title,
                field_count: fields.length,
                fields: fields.slice(0, 60),
                missing_required: missingRequired,
                validation_errors: errors.concat(customErrors),
            };
        })()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        return {"ok": True, "method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, "verified": True, "form": val}

    if cmd == "fill_form":
        # Semantic batch form filler: handles text, textarea, date, select (by value or label),
        # checkbox/radio (bool), scrolls off-screen fields into view, detects conditional fields,
        # and reads back EVERY field for verification — ZERO physical mouse movement.
        fields = req.get("fields") or []
        if not isinstance(fields, list) or not fields:
            return {"ok": False, "method": "cdp", "error": "fill_form requires non-empty `fields` list."}
        js = f"""(async () => {{
            const items = {json.dumps(fields)};
            const isVis = (el) => {{
                const st = window.getComputedStyle(el);
                return el.type !== 'hidden' && st.display !== 'none' && st.visibility !== 'hidden' && el.offsetParent !== null;
            }};
            // Framework-safe native setter (updates React/Vue/Angular internal value trackers!).
            const setNativeValue = (el, val) => {{
                const tag = el.tagName.toLowerCase();
                const proto = tag === 'textarea'
                    ? HTMLTextAreaElement.prototype
                    : tag === 'select'
                        ? HTMLSelectElement.prototype
                        : HTMLInputElement.prototype;
                const desc = Object.getOwnPropertyDescriptor(proto, 'value');
                if (desc && desc.set) desc.set.call(el, val);
                else el.value = val;
            }};
            const countVisible = () => Array.from(document.querySelectorAll('input,select,textarea')).filter(isVis).length;
            const beforeCount = countVisible();
            const results = [];
            const failedFields = [];
            let alreadyMatchedCount = 0;
            let succeededCount = 0;
            let skippedDisabledCount = 0;
            let skippedReadonlyCount = 0;
            let textBatchCount = 0;
            let specialControlsCount = 0;
            const isTextItem = (it) => {{
                const el = it.selector ? document.querySelector(it.selector) : null;
                if (!el) return false;
                const t = (el.type || el.tagName).toLowerCase();
                return ['text', 'email', 'tel', 'url', 'search', 'password', 'number', 'textarea'].includes(t)
                    && !el.getAttribute('aria-autocomplete') && el.getAttribute('role') !== 'combobox';
            }};
            const orderedItems = [
                ...items.map((it, idx) => ({{it, idx}})).filter(x => isTextItem(x.it)),
                ...items.map((it, idx) => ({{it, idx}})).filter(x => !isTextItem(x.it)),
            ];
            for (const {{it: item, idx: i}} of orderedItems) {{
                const sel = item.selector || '';
                const el = sel ? document.querySelector(sel) : null;
                if (!el) {{
                    const err = {{selector: sel, ok: false, error: 'Field not found', fallback_needed: true}};
                    results.push(err);
                    failedFields.push(err);
                    if (i === 0) {{
                        return {{
                            ok: false,
                            verified: false,
                            aborted_on_first_field: true,
                            results,
                            failed_fields: failedFields,
                            succeeded_count: 0,
                            already_matched_count: 0,
                            skipped_disabled_count: skippedDisabledCount,
                            skipped_readonly_count: skippedReadonlyCount,
                            text_batch_count: textBatchCount,
                            special_controls_count: specialControlsCount,
                            before_field_count: beforeCount,
                            after_field_count: beforeCount,
                            conditional_fields_added: 0,
                            missing_required: [],
                            validation_errors: ['First field selector could not be resolved — aborted batch to prevent cascading errors.'],
                        }};
                    }}
                    continue;
                }}
                if (el.disabled) {{
                    skippedDisabledCount++;
                    results.push({{selector: sel, ok: false, skipped: true, reason: 'disabled', verified: false}});
                    continue;
                }}
                if (el.readOnly && el.tagName.toLowerCase() !== 'select') {{
                    skippedReadonlyCount++;
                    results.push({{selector: sel, ok: false, skipped: true, reason: 'read_only', verified: false}});
                    continue;
                }}
                el.scrollIntoView({{block: 'center', behavior: 'instant'}});
                const type = (el.type || el.tagName).toLowerCase();
                if (isTextItem(item)) textBatchCount++; else specialControlsCount++;
                let verified = false;
                let actual = null;
                let alreadyMatched = false;
                let usedMethod = 'cdp_native_setter';
                if (type === 'checkbox') {{
                    const want = !!item.value;
                    if (el.checked === want) {{
                        alreadyMatched = true;
                        usedMethod = 'already_matched';
                    }} else {{
                        el.click();
                        if (el.checked !== want) {{
                            el.checked = want;
                            el.dispatchEvent(new Event('change', {{bubbles: true}}));
                        }}
                    }}
                    actual = !!el.checked;
                    verified = (actual === want);
                }} else if (type === 'radio') {{
                    if (el.checked) {{
                        alreadyMatched = true;
                        usedMethod = 'already_matched';
                    }} else {{
                        el.click();
                        el.checked = true;
                        el.dispatchEvent(new Event('input', {{bubbles: true}}));
                        el.dispatchEvent(new Event('change', {{bubbles: true}}));
                    }}
                    actual = !!el.checked;
                    verified = (actual === true);
                }} else if (type === 'range') {{
                    usedMethod = 'cdp_range_setter';
                    const minV = el.min !== '' ? Number(el.min) : 0;
                    const maxV = el.max !== '' ? Number(el.max) : 100;
                    const wantNum = Math.max(minV, Math.min(maxV, Number(item.value)));
                    if (Number(el.value) === wantNum) {{
                        alreadyMatched = true;
                        usedMethod = 'already_matched';
                    }} else {{
                        setNativeValue(el, String(wantNum));
                        el.dispatchEvent(new Event('input', {{bubbles: true}}));
                        el.dispatchEvent(new Event('change', {{bubbles: true}}));
                    }}
                    actual = Number(el.value);
                    verified = Math.abs(actual - wantNum) <= 0.01;
                }} else if (el.getAttribute('aria-haspopup') === 'listbox' && el.tagName.toLowerCase() !== 'select' && el.tagName.toLowerCase() !== 'input') {{
                    usedMethod = 'cdp_custom_dropdown';
                    const want = String(item.value ?? '').trim().toLowerCase();
                    el.click();
                    await new Promise(r => setTimeout(r, 80));
                    const opt = Array.from(document.querySelectorAll('[role="option"],li[data-value],.dropdown-item'))
                        .find(n => (n.offsetParent !== null || n.getBoundingClientRect().height > 0)
                            && ((n.innerText || n.textContent || '').trim().toLowerCase() === want
                                || (n.innerText || n.textContent || '').trim().toLowerCase().includes(want)));
                    if (opt) {{
                        opt.click();
                        await new Promise(r => setTimeout(r, 40));
                        actual = (el.innerText || el.textContent || el.value || '').trim();
                        verified = actual.toLowerCase().includes(want);
                    }} else {{
                        actual = '';
                        verified = false;
                    }}
                }} else if (el.tagName.toLowerCase() === 'select') {{
                    const want = String(item.value ?? '').trim();
                    const opts = Array.from(el.options);
                    const match = opts.find(o => o.value === want)
                        || opts.find(o => (o.text || '').trim().toLowerCase() === want.toLowerCase())
                        || opts.find(o => (o.text || '').trim().toLowerCase().includes(want.toLowerCase()));
                    if (!match) {{
                        const err = {{selector: sel, ok: false, error: `Option '${{want}}' not found`, fallback_needed: true}};
                        results.push(err);
                        failedFields.push(err);
                        continue;
                    }}
                    if (el.value === match.value) {{
                        alreadyMatched = true;
                        usedMethod = 'already_matched';
                    }} else {{
                        setNativeValue(el, match.value);
                        el.dispatchEvent(new Event('input', {{bubbles: true}}));
                        el.dispatchEvent(new Event('change', {{bubbles: true}}));
                    }}
                    actual = el.value;
                    verified = (actual === match.value);
                }} else {{
                    const want = String(item.value ?? '');
                    if (el.value === want && want !== '') {{
                        alreadyMatched = true;
                        usedMethod = 'already_matched';
                    }} else {{
                        el.focus();
                        setNativeValue(el, want);
                        el.dispatchEvent(new Event('input', {{bubbles: true}}));
                        // Handle ARIA/datalist autocomplete suggestions if rendered!
                        if (el.getAttribute('aria-autocomplete') || el.getAttribute('role') === 'combobox') {{
                            usedMethod = 'cdp_autocomplete';
                            await new Promise(r => setTimeout(r, 60));
                            const sug = Array.from(document.querySelectorAll('[role="option"],.autocomplete-item,.suggestion-item'))
                                .find(n => n.offsetParent !== null && (n.innerText || '').trim().toLowerCase().includes(want.toLowerCase()));
                            if (sug) sug.click();
                        }}
                        el.dispatchEvent(new Event('change', {{bubbles: true}}));
                        el.dispatchEvent(new Event('blur', {{bubbles: true}}));
                    }}
                    actual = el.value;
                    verified = (actual === want) || (usedMethod === 'cdp_autocomplete' && actual.toLowerCase().includes(want.toLowerCase()));
                }}
                if (alreadyMatched) alreadyMatchedCount++;
                if (verified) succeededCount++;
                const row = {{
                    selector: sel,
                    ok: verified,
                    verified: verified,
                    already_matched: alreadyMatched,
                    method: usedMethod,
                    actual: actual,
                    invalid: !el.checkValidity(),
                    validation_message: el.validationMessage || ''
                }};
                results.push(row);
                if (!verified) failedFields.push({{...row, fallback_needed: true}});
            }}
            await new Promise(r => setTimeout(r, 80));
            const afterCount = countVisible();
            const missingRequired = Array.from(document.querySelectorAll('input,select,textarea'))
                .filter(el => isVis(el) && !!(el.required || el.getAttribute('aria-required') === 'true'))
                .filter(el => (el.type === 'checkbox') ? !el.checked : !String(el.value || '').trim())
                .map(el => el.id || el.name || el.type);
            const validationErrors = Array.from(document.querySelectorAll('input,select,textarea'))
                .filter(el => isVis(el) && !el.checkValidity())
                .map(el => `${{el.id || el.name}}: ${{el.validationMessage}}`);
            return {{
                ok: failedFields.length === 0,
                verified: failedFields.length === 0 && validationErrors.length === 0,
                results,
                failed_fields: failedFields,
                succeeded_count: succeededCount,
                already_matched_count: alreadyMatchedCount,
                skipped_disabled_count: skippedDisabledCount,
                skipped_readonly_count: skippedReadonlyCount,
                text_batch_count: textBatchCount,
                special_controls_count: specialControlsCount,
                before_field_count: beforeCount,
                after_field_count: afterCount,
                conditional_fields_added: Math.max(0, afterCount - beforeCount),
                missing_required: missingRequired,
                validation_errors: validationErrors,
            }};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js, timeout=10.0))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "fill_form returned unexpected result."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "inspect":
        js = """(() => {
            const els = [];
            const nodes = document.querySelectorAll('a,button,input,textarea,select,[role="button"],[role="link"]');
            for (let i = 0; i < nodes.length && els.length < 40; i++) {
                const n = nodes[i];
                const r = n.getBoundingClientRect();
                if (r.width <= 0 || r.height <= 0) continue;
                const label = (n.innerText || n.value || n.getAttribute('aria-label') || n.placeholder || n.name || n.id || '').trim().slice(0, 80);
                els.push({
                    id: els.length + 1,
                    tag: n.tagName.toLowerCase(),
                    dom_id: n.id || '',
                    name: label,
                    type: n.type || '',
                    value: (typeof n.value === 'string' ? n.value.slice(0, 80) : ''),
                    href: (n.href || '').slice(0, 140)
                });
            }
            return {
                url: location.href,
                title: document.title,
                text_preview: (document.body ? document.body.innerText : '').trim().slice(0, 1200),
                elements: els
            };
        })()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        return {"ok": True, "method": "cdp", "verified": True, "page": val}

    if cmd == "click":
        selector = req.get("selector") or ""
        text_q = req.get("text") or ""
        if not selector and not text_q:
            return {"ok": False, "method": "cdp", "error": "click requires `selector` or `text`."}
        js = f"""(() => {{
            const sel = {json.dumps(selector)};
            const tq = {json.dumps(text_q)}.trim().toLowerCase();
            let el = sel ? document.querySelector(sel) : null;
            if (!el && tq) {{
                const nodes = Array.from(document.querySelectorAll('a,button,input[type="submit"],input[type="button"],[role="button"]'));
                el = nodes.find(n => (n.innerText || n.value || n.getAttribute('aria-label') || '').trim().toLowerCase() === tq)
                  || nodes.find(n => (n.innerText || n.value || n.getAttribute('aria-label') || '').trim().toLowerCase().includes(tq));
            }}
            if (!el) return {{ok: false, error: 'Element not found on page.'}};
            const beforeUrl = location.href;
            el.scrollIntoView({{block: 'center'}});
            el.click();
            return {{
                ok: true,
                clicked: (el.innerText || el.value || el.id || el.tagName).trim().slice(0, 80),
                before_url: beforeUrl,
                after_url: location.href,
                title: document.title
            }};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict) or not val.get("ok"):
            return {"ok": False, "method": "cdp", "error": (val or {}).get("error", "Click failed.")}
        return {"ok": True, "method": "cdp", "verified": True, **val}

    if cmd == "fill":
        selector = req.get("selector") or ""
        value = req.get("value")
        if not selector or value is None:
            return {"ok": False, "method": "cdp", "error": "fill requires `selector` and `value`."}
        js = f"""(() => {{
            const el = document.querySelector({json.dumps(selector)});
            if (!el) return {{ok: false, error: 'Input element not found.'}};
            el.focus();
            el.value = {json.dumps(str(value))};
            el.dispatchEvent(new Event('input', {{bubbles: true}}));
            el.dispatchEvent(new Event('change', {{bubbles: true}}));
            return {{ok: true, value_now: String(el.value), matches: String(el.value) === {json.dumps(str(value))}}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict) or not val.get("ok"):
            return {"ok": False, "method": "cdp", "error": (val or {}).get("error", "Fill failed.")}
        return {"ok": True, "method": "cdp", "verified": bool(val.get("matches")), **val}

    if cmd == "adjust_numeric":
        selector = req.get("selector") or ""
        delta = req.get("delta")
        target_value = req.get("target_value")
        if not selector:
            return {"ok": False, "method": "cdp", "error": "adjust_numeric requires `selector`."}
        if delta is None and target_value is None:
            return {"ok": False, "method": "cdp", "error": "adjust_numeric requires `delta` or `target_value`."}
        js = f"""(() => {{
            const el = document.querySelector({json.dumps(selector)});
            if (!el) return {{ok: false, error: 'Numeric/slider control not found.'}};
            const isAriaSlider = el.getAttribute('role') === 'slider';
            if (isAriaSlider) {{
                const minV = Number(el.getAttribute('aria-valuemin') ?? 0);
                const maxV = Number(el.getAttribute('aria-valuemax') ?? 100);
                const before = Number(el.getAttribute('aria-valuenow') ?? minV);
                const rawTarget = {json.dumps(target_value)} !== null
                    ? Number({json.dumps(target_value)})
                    : before + Number({json.dumps(delta)});
                const clamped = Math.max(minV, Math.min(maxV, rawTarget));
                const r = el.getBoundingClientRect();
                const ratio = maxV > minV ? (clamped - minV) / (maxV - minV) : 0;
                const tx = r.left + ratio * r.width;
                const ty = r.top + r.height / 2;
                el.focus();
                el.dispatchEvent(new PointerEvent('pointerdown', {{bubbles: true, clientX: tx, clientY: ty}}));
                el.dispatchEvent(new MouseEvent('mousedown', {{bubbles: true, clientX: tx, clientY: ty}}));
                el.dispatchEvent(new PointerEvent('pointermove', {{bubbles: true, clientX: tx, clientY: ty}}));
                el.dispatchEvent(new MouseEvent('mousemove', {{bubbles: true, clientX: tx, clientY: ty}}));
                el.dispatchEvent(new PointerEvent('pointerup', {{bubbles: true, clientX: tx, clientY: ty}}));
                el.dispatchEvent(new MouseEvent('mouseup', {{bubbles: true, clientX: tx, clientY: ty}}));
                el.dispatchEvent(new MouseEvent('click', {{bubbles: true, clientX: tx, clientY: ty}}));
                const after = Number(el.getAttribute('aria-valuenow') ?? before);
                return {{
                    ok: true,
                    verified: Math.abs(after - clamped) <= Math.max(1, (maxV - minV) * 0.02),
                    control_type: 'aria_slider',
                    before, target: clamped, after, min: minV, max: maxV,
                }};
            }}
            const before = Number(el.value || 0);
            const step = Number(el.step || 1) || 1;
            const hasMin = el.min !== '' && el.min !== undefined;
            const hasMax = el.max !== '' && el.max !== undefined;
            const minV = hasMin ? Number(el.min) : -Infinity;
            const maxV = hasMax ? Number(el.max) : Infinity;
            const rawTarget = {json.dumps(target_value)} !== null
                ? Number({json.dumps(target_value)})
                : before + Number({json.dumps(delta)});
            const clamped = Math.max(minV, Math.min(maxV, rawTarget));
            const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
            el.focus();
            if (setter) setter.call(el, String(clamped));
            else el.value = String(clamped);
            el.dispatchEvent(new Event('input', {{bubbles: true}}));
            el.dispatchEvent(new Event('change', {{bubbles: true}}));
            const after = Number(el.value || 0);
            const intendedDir = Math.sign(clamped - before);
            const actualDir = Math.sign(after - before);
            const wrongDir = intendedDir !== 0 && actualDir !== 0 && intendedDir !== actualDir;
            return {{
                ok: !wrongDir,
                verified: !wrongDir && Math.abs(after - clamped) <= 1e-6,
                control_type: el.type || 'number',
                before,
                target: clamped,
                after,
                step,
                wrong_direction: wrongDir,
            }};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "adjust_numeric failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "scroll_page":
        direction = (req.get("direction") or "down").strip().lower()
        amount = max(1, min(int(req.get("amount", 1)), 6))
        px = amount * 100
        dx, dy = 0, 0
        if direction == "up":
            dy = -px
        elif direction == "left":
            dx = -px
        elif direction == "right":
            dx = px
        else:
            dy = px
        js = f"""(() => {{
            const beforeX = window.scrollX || 0;
            const beforeY = window.scrollY || 0;
            window.scrollBy({{left: {dx}, top: {dy}, behavior: 'instant'}});
            const afterX = window.scrollX || 0;
            const afterY = window.scrollY || 0;
            const changed = (afterX !== beforeX) || (afterY !== beforeY);
            const atBottom = (window.innerHeight + afterY) >= (document.documentElement.scrollHeight - 2);
            const atTop = afterY <= 0;
            return {{ok: true, verified: changed, before_x: beforeX, before_y: beforeY, after_x: afterX, after_y: afterY, changed, at_top: atTop, at_bottom: atBottom, delta_px: {{dx: {dx}, dy: {dy}}}}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "scroll_page failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "upload_file":
        # Real browser upload via CDP `DOM.setFileInputFiles` (supports hidden file inputs,
        # checks `accept` attribute, verifies files[0].name readback — ZERO physical drag!).
        selector = req.get("selector") or 'input[type="file"]'
        file_path = os.path.abspath(str(req.get("file_path") or ""))
        if not file_path or not os.path.isfile(file_path):
            return {"ok": False, "method": "cdp", "error": f"Local file not found: {file_path}"}
        file_name = os.path.basename(file_path)

        async def _do_upload():
            import websockets
            async with websockets.connect(ws_url, open_timeout=2.5, close_timeout=1.0, max_size=4 * 1024 * 1024) as ws:
                next_id = 1
                async def call_cdp(method: str, params: dict | None = None):
                    nonlocal next_id
                    cid = next_id
                    next_id += 1
                    msg = {"id": cid, "method": method}
                    if params:
                        msg["params"] = params
                    await ws.send(json.dumps(msg))
                    while True:
                        raw = json.loads(await asyncio.wait_for(ws.recv(), timeout=6.0))
                        if raw.get("id") == cid:
                            if "error" in raw:
                                raise RuntimeError(str(raw["error"]))
                            return raw.get("result", {})

                await call_cdp("DOM.enable")
                doc = await call_cdp("DOM.getDocument", {"depth": -1})
                root_id = doc["root"]["nodeId"]
                q = await call_cdp("DOM.querySelector", {"nodeId": root_id, "selector": selector})
                node_id = q.get("nodeId", 0)
                if not node_id:
                    return {"ok": False, "method": "cdp", "error": f"File input `{selector}` not found on page."}
                # Read `accept` metadata before uploading.
                meta = await call_cdp("Runtime.evaluate", {
                    "expression": f"""(() => {{
                        const el = document.querySelector({json.dumps(selector)});
                        if (!el) return null;
                        return {{accept: el.getAttribute('accept') || '', multiple: !!el.multiple, hidden: el.offsetParent === null}};
                    }})()""",
                    "returnByValue": True,
                })
                info = (meta.get("result") or {}).get("value") or {}
                await call_cdp("DOM.setFileInputFiles", {"nodeId": node_id, "files": [file_path]})
                # Dispatch change/input events for frameworks (React/Vue/etc.) and verify readback!
                ver = await call_cdp("Runtime.evaluate", {
                    "expression": f"""(() => {{
                        const el = document.querySelector({json.dumps(selector)});
                        if (!el) return {{ok: false}};
                        el.dispatchEvent(new Event('input', {{bubbles: true}}));
                        el.dispatchEvent(new Event('change', {{bubbles: true}}));
                        const names = Array.from(el.files || []).map(f => f.name);
                        const sizes = Array.from(el.files || []).map(f => f.size);
                        return {{
                            ok: names.length > 0,
                            files: names,
                            sizes: sizes,
                            matched: names.includes({json.dumps(file_name)}),
                            page_mentions_file: (document.body?.innerText || '').includes({json.dumps(file_name)}),
                        }};
                    }})()""",
                    "returnByValue": True,
                })
                v = (ver.get("result") or {}).get("value") or {}
                return {
                    "ok": bool(v.get("ok")),
                    "verified": bool(v.get("matched")),
                    "method": "cdp",
                    "tier": "browser_semantic",
                    "moved_physical_cursor": False,
                    "selector": selector,
                    "accept": info.get("accept", ""),
                    "hidden_input": bool(info.get("hidden")),
                    "files": v.get("files", []),
                    "sizes": v.get("sizes", []),
                    "page_mentions_file": bool(v.get("page_mentions_file")),
                }

        return asyncio.run(_do_upload())

    if cmd == "scroll_to_element":
        selector = req.get("selector") or ""
        text_q = req.get("text") or ""
        if not selector and not text_q:
            return {"ok": False, "method": "cdp", "error": "scroll_to_element requires `selector` or `text`."}
        js = f"""(() => {{
            const sel = {json.dumps(selector)};
            const tq = {json.dumps(text_q)}.trim().toLowerCase();
            let el = sel ? document.querySelector(sel) : null;
            if (!el && tq) {{
                const all = Array.from(document.querySelectorAll('a,button,input,select,textarea,label,h1,h2,h3,p,div,span'));
                el = all.find(n => (n.innerText || '').trim().toLowerCase() === tq)
                  || all.find(n => (n.innerText || '').trim().toLowerCase().includes(tq));
            }}
            if (!el) return {{ok: false, error: 'Element not found in DOM.'}};
            const inView = (r) => r.top >= 0 && r.bottom <= window.innerHeight && r.left >= 0 && r.right <= window.innerWidth;
            const beforeRect = el.getBoundingClientRect();
            const wasVisible = inView(beforeRect);
            const beforeY = window.scrollY || 0;
            const scrollAncestors = [];
            let cur = el.parentElement;
            while (cur) {{
                if (cur.scrollHeight > cur.clientHeight + 1 || cur.scrollWidth > cur.clientWidth + 1) {{
                    scrollAncestors.push({{node: cur, top: cur.scrollTop, left: cur.scrollLeft}});
                }}
                cur = cur.parentElement;
            }}
            if (!wasVisible) el.scrollIntoView({{block: 'center', inline: 'nearest', behavior: 'instant'}});
            const afterRect = el.getBoundingClientRect();
            const nowVisible = inView(afterRect);
            const windowScrolled = Math.abs((window.scrollY || 0) - beforeY) > 1;
            const nestedScrolled = scrollAncestors.some(a =>
                Math.abs(a.node.scrollTop - a.top) > 1 || Math.abs(a.node.scrollLeft - a.left) > 1
            );
            const rectMoved = Math.abs(afterRect.top - beforeRect.top) > 1 || Math.abs(afterRect.left - beforeRect.left) > 1;
            const cx = afterRect.left + afterRect.width / 2;
            const cy = afterRect.top + afterRect.height / 2;
            const hit = (cx >= 0 && cy >= 0 && cx < window.innerWidth && cy < window.innerHeight)
                ? document.elementFromPoint(cx, cy) : null;
            const obstructed = !!(hit && hit !== el && !el.contains(hit) && !hit.contains(el));
            return {{
                ok: true,
                verified: nowVisible,
                already_visible: wasVisible,
                scrolled: windowScrolled || nestedScrolled || rectMoved,
                nested_scrolled: nestedScrolled,
                in_viewport: nowVisible,
                obstructed: obstructed,
                obstructed_by: obstructed && hit ? (hit.id || hit.className || hit.tagName) : '',
                rect: {{x: Math.round(afterRect.left), y: Math.round(afterRect.top), w: Math.round(afterRect.width), h: Math.round(afterRect.height)}},
            }};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "scroll_to_element failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "find_element":
        query = (req.get("query") or "").strip()
        if not query:
            return {"ok": False, "method": "cdp", "error": "find_element requires non-empty `query`."}
        js = f"""(() => {{
            const q = {json.dumps(query)}.toLowerCase();
            function selFor(el) {{
                if (el.id) return '#' + CSS.escape(el.id);
                if (el.name) return `${{el.tagName.toLowerCase()}}[name="${{CSS.escape(el.name)}}"]`;
                return el.tagName.toLowerCase();
            }}
            function accName(el) {{
                if (el.getAttribute('aria-label')) return el.getAttribute('aria-label');
                if (el.id) {{
                    const l = document.querySelector(`label[for="${{CSS.escape(el.id)}}"]`);
                    if (l && l.innerText) return l.innerText;
                }}
                return el.innerText || el.placeholder || el.value || el.title || el.name || '';
            }}
            const nodes = Array.from(document.querySelectorAll('a,button,input,select,textarea,[role="button"],[role="link"],[role="checkbox"],[role="tab"],h1,h2,h3'));
            const matches = [];
            for (const el of nodes) {{
                const name = String(accName(el) || '').trim();
                const hay = (name + ' ' + (el.id || '') + ' ' + (el.name || '') + ' ' + (el.placeholder || '')).toLowerCase();
                if (!hay.includes(q)) continue;
                const r = el.getBoundingClientRect();
                const st = window.getComputedStyle(el);
                const visible = r.width > 0 && r.height > 0 && st.display !== 'none' && st.visibility !== 'hidden' && el.offsetParent !== null;
                matches.push({{
                    selector: selFor(el),
                    tag: el.tagName.toLowerCase(),
                    role: el.getAttribute('role') || el.type || el.tagName.toLowerCase(),
                    name: name.slice(0, 80),
                    visible,
                    disabled: !!el.disabled,
                    in_viewport: r.top >= 0 && r.bottom <= window.innerHeight,
                }});
                if (matches.length >= 12) break;
            }}
            return {{ok: matches.length > 0, count: matches.length, matches}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "find_element failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, "verified": bool(val.get("ok")), **val}

    if cmd == "extract_content":
        js = """(() => {
            const headings = Array.from(document.querySelectorAll('h1,h2,h3'))
                .map(h => (h.innerText || '').trim()).filter(Boolean).slice(0, 15);
            const links = Array.from(document.querySelectorAll('a[href]'))
                .map(a => ({text: (a.innerText || '').trim().slice(0, 60), href: a.href.slice(0, 160)}))
                .filter(l => l.text).slice(0, 15);
            const text = (document.body ? document.body.innerText : '').replace(/\\s+/g, ' ').trim().slice(0, 3000);
            return {url: location.href, title: document.title, headings, links, text};
        })()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        return {"ok": True, "verified": True, "method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, "content": val}

    if cmd == "select_option":
        selector = req.get("selector") or ""
        value = str(req.get("value") or "").strip()
        if not selector or not value:
            return {"ok": False, "method": "cdp", "error": "select_option requires `selector` and `value`."}
        js = f"""(async () => {{
            const el = document.querySelector({json.dumps(selector)});
            if (!el) return {{ok: false, error: 'Dropdown element not found.'}};
            const want = {json.dumps(value)}.toLowerCase();
            // 1. Native <select> element
            if (el.tagName.toLowerCase() === 'select') {{
                const opts = Array.from(el.options);
                const match = opts.find(o => o.value.toLowerCase() === want)
                    || opts.find(o => (o.text || '').trim().toLowerCase() === want)
                    || opts.find(o => (o.text || '').trim().toLowerCase().includes(want));
                if (!match) return {{ok: false, error: 'Option not found in dropdown.', available_options: opts.slice(0,25).map(o => (o.text||'').trim())}};
                el.value = match.value;
                el.dispatchEvent(new Event('input', {{bubbles: true}}));
                el.dispatchEvent(new Event('change', {{bubbles: true}}));
                return {{ok: true, verified: el.value === match.value, control_type: 'native_select', selected_value: el.value, selected_text: (match.text || '').trim()}};
            }}
            // 2. Custom JS/ARIA dropdown ([role="combobox"], [aria-haspopup], button menus, nested!)
            const beforeText = (el.innerText || el.value || '').trim();
            el.scrollIntoView({{block: 'center'}});
            el.click();
            const isVis = (n) => {{
                if (!n) return false;
                const r = n.getBoundingClientRect();
                const st = window.getComputedStyle(n);
                return (r.width > 0 || r.height > 0) && st.display !== 'none' && st.visibility !== 'hidden' && n.offsetParent !== null;
            }};
            let cands = [];
            for (let attempt = 0; attempt < 6; attempt++) {{
                await new Promise(r => setTimeout(r, 80));
                cands = Array.from(document.querySelectorAll('[role="option"], [role="menuitem"], [role="menuitemradio"], [role="menuitemcheckbox"], li[data-value], .dropdown-item, .menu-item')).filter(isVis);
                if (cands.length > 0) break;
            }}
            const match = cands.find(o => (o.innerText || '').trim().toLowerCase() === want)
                || cands.find(o => (o.getAttribute('data-value') || '').toLowerCase() === want)
                || cands.find(o => (o.innerText || '').trim().toLowerCase().includes(want));
            if (!match) {{
                return {{ok: false, verified: false, control_type: 'custom_dropdown', error: 'Option not found in expanded menu.', available_options: cands.slice(0,25).map(o => (o.innerText||'').trim())}};
            }}
            match.click();
            await new Promise(r => setTimeout(r, 120));
            const afterText = (el.innerText || el.value || '').trim();
            const ariaSel = match.getAttribute('aria-selected') === 'true';
            const verified = ariaSel || afterText.toLowerCase().includes(want) || (afterText !== beforeText && !!afterText);
            return {{ok: true, verified, control_type: 'custom_dropdown', before: beforeText, selected_text: (match.innerText||'').trim(), after: afterText}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "select_option failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "toggle_checkbox":
        selector = req.get("selector") or ""
        checked = req.get("checked")
        if not selector:
            return {"ok": False, "method": "cdp", "error": "toggle_checkbox requires `selector`."}
        js = f"""(() => {{
            const el = document.querySelector({json.dumps(selector)});
            if (!el) return {{ok: false, error: 'Checkbox/switch not found.'}};
            const isNative = el.tagName.toLowerCase() === 'input' && (el.type === 'checkbox' || el.type === 'radio');
            const isAria = ['checkbox', 'switch', 'radio'].includes(el.getAttribute('role') || '');
            if (!isNative && !isAria) return {{ok: false, error: 'Element is not a checkbox/switch/radio.'}};
            const readState = () => isNative ? !!el.checked : (el.getAttribute('aria-checked') === 'true');
            const before = readState();
            const want = {json.dumps(checked)} === null ? !before : !!{json.dumps(checked)};
            if (before === want) {{
                return {{ok: true, verified: true, unchanged: true, before, after: before}};
            }}
            if (isNative) {{
                el.checked = want;
                el.dispatchEvent(new Event('input', {{bubbles: true}}));
                el.dispatchEvent(new Event('change', {{bubbles: true}}));
            }} else {{
                el.click();
            }}
            const after = readState();
            return {{ok: true, verified: after === want, before, after}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "toggle_checkbox failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "list_accounts":
        js = r"""(() => {
            const url = location.href;
            const text = (document.body?.innerText || '').toLowerCase();
            if (text.includes('verify it') || text.includes('not a robot') || document.querySelector('iframe[src*="recaptcha"], iframe[src*="hcaptcha"]')) {
                return {ok: true, requires_user_action: true, gate: 'captcha', url, accounts: []};
            }
            if (document.querySelector('input[type="password"]')) {
                return {ok: true, requires_user_action: true, gate: 'password', url, accounts: []};
            }
            const nodes = Array.from(document.querySelectorAll('[data-identifier], [data-email], [data-authuser], [role="link"], [role="option"], li'));
            const seen = new Set();
            const accounts = [];
            for (const n of nodes) {
                const email = (n.getAttribute('data-identifier') || n.getAttribute('data-email') || '').trim();
                const txt = (n.innerText || '').trim().replace(/\s+/g, ' ');
                const foundEmail = email || (txt.match(/[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}/) || [''])[0];
                if (!foundEmail || seen.has(foundEmail.toLowerCase())) continue;
                const r = n.getBoundingClientRect();
                if (r.width <= 0 || r.height <= 0) continue;
                seen.add(foundEmail.toLowerCase());
                accounts.push({index: accounts.length, email: foundEmail, label: txt.slice(0, 120)});
            }
            return {ok: true, url, account_count: accounts.length, accounts};
        })()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "list_accounts failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "select_account":
        query = str(req.get("query") or "").strip()
        if not query:
            return {"ok": False, "method": "cdp", "error": "select_account requires explicit `query` (email or display name); never picks first account blindly."}
        js_click = f"""(() => {{
            const beforeUrl = location.href;
            const bodyLow = (document.body?.innerText || '').toLowerCase();
            if (bodyLow.includes('not a robot') || document.querySelector('iframe[src*="recaptcha"], iframe[src*="hcaptcha"]')) {{
                return {{ok: false, requires_user_action: true, gate: 'captcha', error: 'CAPTCHA detected — hand control to user.'}};
            }}
            if (document.querySelector('input[type="password"]')) {{
                return {{ok: false, requires_user_action: true, gate: 'password', error: 'Password required — hand control to user.'}};
            }}
            const nodes = Array.from(document.querySelectorAll('[data-identifier], [data-email], [data-authuser], [role="link"], [role="option"], li'));
            const seen = new Set();
            const candidates = [];
            for (const n of nodes) {{
                const email = (n.getAttribute('data-identifier') || n.getAttribute('data-email') || '').trim();
                const txt = (n.innerText || '').trim().replace(/\\s+/g, ' ');
                const foundEmail = email || (txt.match(/[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\\.[a-zA-Z]{{2,}}/) || [''])[0];
                if (!foundEmail || seen.has(foundEmail.toLowerCase())) continue;
                const r = n.getBoundingClientRect();
                if (r.width <= 0 || r.height <= 0) continue;
                seen.add(foundEmail.toLowerCase());
                candidates.push({{el: n, email: foundEmail, label: txt.slice(0, 120)}});
            }}
            const q = {json.dumps(query)}.toLowerCase();
            let matches = candidates.filter(c => c.email.toLowerCase() === q);
            if (matches.length === 0) matches = candidates.filter(c => c.email.toLowerCase().includes(q) || c.label.toLowerCase().includes(q));
            if (matches.length === 0) {{
                return {{ok: false, error: 'No matching account found.', accounts: candidates.map(c => ({{email: c.email, label: c.label}}))}};
            }}
            if (matches.length > 1) {{
                return {{ok: false, ambiguous: true, error: 'Multiple accounts match — ask user to clarify.', matches: matches.map(c => ({{email: c.email, label: c.label}}))}};
            }}
            const target = matches[0];
            target.el.scrollIntoView({{block: 'center'}});
            target.el.click();
            return {{ok: true, clicked: true, selected_email: target.email, selected_label: target.label, before_url: beforeUrl}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js_click))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "select_account failed."}
        if not val.get("ok") or not val.get("clicked"):
            return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}
        # Verify post-click navigation outside the destroyed execution context!
        import time as _time
        _time.sleep(0.45)
        after_url = val.get("before_url", "")
        has_pw = False
        try:
            ws_after, _meta = _pick_page_ws(port, tab_id)
            state_after = asyncio.run(_cdp_eval(ws_after, "({url: location.href, has_pw: !!document.querySelector('input[type=\"password\"]')})"))
            if isinstance(state_after, dict):
                after_url = state_after.get("url") or after_url
                has_pw = bool(state_after.get("has_pw"))
        except Exception:
            pass
        verified = (after_url != val.get("before_url", "")) or has_pw
        val.pop("clicked", None)
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val, "after_url": after_url, "verified": verified}

    if cmd == "element_state":
        selector = req.get("selector") or ""
        if not selector:
            return {"ok": False, "method": "cdp", "error": "element_state requires `selector`."}
        js = f"""(() => {{
            const el = document.querySelector({json.dumps(selector)});
            if (!el) return {{ok: true, exists: false, visible: false, interactable: false, obstructed: false}};
            const st = window.getComputedStyle(el);
            const r = el.getBoundingClientRect();
            const visible = r.width > 0 && r.height > 0 && st.display !== 'none' && st.visibility !== 'hidden' && el.offsetParent !== null;
            const cx = r.left + r.width / 2;
            const cy = r.top + r.height / 2;
            const inView = cx >= 0 && cy >= 0 && cx < window.innerWidth && cy < window.innerHeight;
            const hit = (visible && inView) ? document.elementFromPoint(cx, cy) : null;
            const obstructed = !!(hit && hit !== el && !el.contains(hit) && !hit.contains(el));
            return {{
                ok: true,
                exists: true,
                visible: visible,
                interactable: visible && !el.disabled && st.pointerEvents !== 'none' && !obstructed,
                disabled: !!el.disabled,
                in_viewport: inView,
                obstructed: obstructed,
                obstructed_by: obstructed && hit ? (hit.id || hit.className || hit.tagName) : '',
                rect: {{x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height)}},
            }};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "element_state failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "drag_drop":
        src_sel = req.get("source_selector") or ""
        dst_sel = req.get("dest_selector") or ""
        if not src_sel or not dst_sel:
            return {"ok": False, "method": "cdp", "error": "drag_drop requires source_selector and dest_selector."}
        js = f"""(() => {{
            const src = document.querySelector({json.dumps(src_sel)});
            const dst = document.querySelector({json.dumps(dst_sel)});
            if (!src) return {{ok: false, error: 'Source element not found.'}};
            if (!dst) return {{ok: false, error: 'Destination element not found.'}};
            const dt = new DataTransfer();
            src.scrollIntoView({{block: 'center'}});
            dst.scrollIntoView({{block: 'center'}});
            src.dispatchEvent(new DragEvent('dragstart', {{bubbles: true, cancelable: true, dataTransfer: dt}}));
            dst.dispatchEvent(new DragEvent('dragenter', {{bubbles: true, cancelable: true, dataTransfer: dt}}));
            dst.dispatchEvent(new DragEvent('dragover', {{bubbles: true, cancelable: true, dataTransfer: dt}}));
            dst.dispatchEvent(new DragEvent('drop', {{bubbles: true, cancelable: true, dataTransfer: dt}}));
            src.dispatchEvent(new DragEvent('dragend', {{bubbles: true, cancelable: true, dataTransfer: dt}}));
            const movedInside = dst.contains(src);
            return {{ok: true, verified: movedInside, moved_into_dest: movedInside}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "drag_drop failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "chess_read_board":
        js = r"""(() => {
            const board = document.querySelector('[data-chessboard], #board, .chessboard, .board');
            if (!board) return {ok: false, error: 'No chessboard element found in active tab.'};
            const orientation = (board.getAttribute('data-orientation') || (board.classList.contains('orientation-black') ? 'black' : 'white')).toLowerCase();
            const turn = (board.getAttribute('data-turn') || 'w').toLowerCase();
            const castling = board.getAttribute('data-castling') || 'KQkq';
            const ep = board.getAttribute('data-en-passant') || '-';
            const cells = board.querySelectorAll('[data-square]');
            if (!cells.length) return {ok: false, error: 'Chessboard found, but no [data-square] cells exist.'};
            const map = {};
            const normPiece = (raw) => {
                if (!raw) return '';
                const s = raw.trim();
                if (s.length === 1 && 'pnbrqkPNBRQK'.includes(s)) return s;
                if (s.length === 2 && (s[0] === 'w' || s[0] === 'b')) {
                    const p = s[1].toLowerCase();
                    if ('pnbrqk'.includes(p)) return s[0] === 'w' ? p.toUpperCase() : p;
                }
                return '';
            };
            cells.forEach(c => {
                const sq = (c.getAttribute('data-square') || '').toLowerCase();
                let pc = normPiece(c.getAttribute('data-piece'));
                if (!pc) {
                    const inner = c.querySelector('[data-piece]');
                    if (inner) pc = normPiece(inner.getAttribute('data-piece'));
                }
                if (sq) map[sq] = pc;
            });
            const files = ['a','b','c','d','e','f','g','h'];
            const ranks = [];
            for (let r = 8; r >= 1; r--) {
                let empty = 0, row = '';
                for (const f of files) {
                    const p = map[f + r] || '';
                    if (!p) empty++;
                    else { if (empty > 0) { row += empty; empty = 0; } row += p; }
                }
                if (empty > 0) row += empty;
                ranks.push(row);
            }
            const placement = ranks.join('/');
            const fen = `${placement} ${turn === 'b' ? 'b' : 'w'} ${castling} ${ep} 0 1`;
            return {
                ok: true,
                orientation,
                turn: turn === 'b' ? 'b' : 'w',
                placement,
                fen,
                squares_count: cells.length,
                url: location.href,
                title: document.title,
            };
        })()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "chess_read_board failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "chess_make_move":
        from_sq = (req.get("from") or "").strip().lower()
        to_sq = (req.get("to") or "").strip().lower()
        promo = (req.get("promotion") or "").strip().lower()
        if len(from_sq) != 2 or len(to_sq) != 2:
            return {"ok": False, "method": "cdp", "error": "chess_make_move requires algebraic `from` and `to` squares."}
        js = f"""(() => {{
            const fromEl = document.querySelector('[data-square={json.dumps(from_sq)}]');
            const toEl = document.querySelector('[data-square={json.dumps(to_sq)}]');
            if (!fromEl || !toEl) return {{ok: false, error: 'Source or target square not found in DOM.'}};
            fromEl.scrollIntoView({{block: 'center'}});
            fromEl.click();
            if ({json.dumps(bool(promo))}) {{
                window.__skydesk_promo = {json.dumps(promo)};
            }}
            toEl.click();
            const board = document.querySelector('[data-chessboard], #board, .chessboard, .board');
            const turn = board ? (board.getAttribute('data-turn') || 'w').toLowerCase() : 'w';
            const castling = board ? (board.getAttribute('data-castling') || 'KQkq') : 'KQkq';
            const ep = board ? (board.getAttribute('data-en-passant') || '-') : '-';
            const orientation = board ? (board.getAttribute('data-orientation') || 'white').toLowerCase() : 'white';
            const cells = board ? board.querySelectorAll('[data-square]') : [];
            const map = {{}};
            const normPiece = (raw) => {{
                if (!raw) return '';
                const s = raw.trim();
                if (s.length === 1 && 'pnbrqkPNBRQK'.includes(s)) return s;
                if (s.length === 2 && (s[0] === 'w' || s[0] === 'b')) {{
                    const p = s[1].toLowerCase();
                    if ('pnbrqk'.includes(p)) return s[0] === 'w' ? p.toUpperCase() : p;
                }}
                return '';
            }};
            cells.forEach(c => {{
                const sq = (c.getAttribute('data-square') || '').toLowerCase();
                let pc = normPiece(c.getAttribute('data-piece'));
                if (!pc) {{
                    const inner = c.querySelector('[data-piece]');
                    if (inner) pc = normPiece(inner.getAttribute('data-piece'));
                }}
                if (sq) map[sq] = pc;
            }});
            const files = ['a','b','c','d','e','f','g','h'];
            const ranks = [];
            for (let r = 8; r >= 1; r--) {{
                let empty = 0, row = '';
                for (const f of files) {{
                    const p = map[f + r] || '';
                    if (!p) empty++;
                    else {{ if (empty > 0) {{ row += empty; empty = 0; }} row += p; }}
                }}
                if (empty > 0) row += empty;
                ranks.push(row);
            }}
            const placement = ranks.join('/');
            return {{
                ok: true,
                from: {json.dumps(from_sq)},
                to: {json.dumps(to_sq)},
                orientation,
                turn: turn === 'b' ? 'b' : 'w',
                placement,
                fen: `${{placement}} ${{turn === 'b' ? 'b' : 'w'}} ${{castling}} ${{ep}} 0 1`,
            }};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js))
        if not isinstance(val, dict):
            return {"ok": False, "method": "cdp", "error": "chess_make_move failed."}
        return {"method": "cdp", "tier": "browser_semantic", "moved_physical_cursor": False, **val}

    if cmd == "wait_for":
        selector = req.get("selector") or ""
        contains = req.get("contains") or ""
        timeout_ms = int(req.get("timeout_ms", 4000))
        js = f"""(async () => {{
            const sel = {json.dumps(selector)};
            const sub = {json.dumps(contains)}.toLowerCase();
            const end = Date.now() + {timeout_ms};
            while (Date.now() < end) {{
                const el = sel ? document.querySelector(sel) : document.body;
                if (el) {{
                    const txt = (el.innerText || el.value || '').trim();
                    if (!sub || txt.toLowerCase().includes(sub)) {{
                        return {{ok: true, verified: true, text: txt.slice(0, 300), url: location.href, title: document.title}};
                    }}
                }}
                await new Promise(r => setTimeout(r, 100));
            }}
            return {{ok: false, error: 'Timed out waiting for selector/text.'}};
        }})()"""
        val = asyncio.run(_cdp_eval(ws_url, js, timeout=(timeout_ms / 1000.0) + 3.0))
        if not isinstance(val, dict) or not val.get("ok"):
            return {"ok": False, "method": "cdp", "error": (val or {}).get("error", "wait_for failed.")}
        return {"ok": True, "method": "cdp", **val}

    return {"ok": False, "method": "cdp", "error": f"Unknown CDP command: {cmd}"}


def main() -> None:
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    if len(sys.argv) >= 2 and sys.argv[1] == "--serve":
        # Persistent JSON-Lines worker mode (eliminates ~500ms cold Python/websockets import per call!).
        for raw in sys.stdin:
            line = raw.strip()
            if not line:
                continue
            req_id = None
            try:
                req = json.loads(line)
                req_id = req.get("id") if isinstance(req, dict) else None
                cmd = req.get("cmd") if isinstance(req, dict) else ""
                if cmd == "ping":
                    res = {"ok": True, "pid": os.getpid(), "persistent": True}
                elif cmd == "quit":
                    out = {"ok": True, "bye": True}
                    if req_id is not None:
                        out["id"] = req_id
                    sys.stdout.write(json.dumps(out) + "\n")
                    sys.stdout.flush()
                    break
                else:
                    res = run_cmd(req)
            except Exception as exc:
                res = {"ok": False, "method": "cdp", "error": str(exc)}
            if req_id is not None and isinstance(res, dict):
                res["id"] = req_id
            sys.stdout.write(json.dumps(res) + "\n")
            sys.stdout.flush()
        return
    if len(sys.argv) < 2:
        print(json.dumps({"ok": False, "method": "cdp", "error": "Missing JSON request argument."}))
        return
    try:
        req = json.loads(sys.argv[1])
        res = run_cmd(req)
    except Exception as exc:
        res = {"ok": False, "method": "cdp", "error": str(exc)}
    print(json.dumps(res))


if __name__ == "__main__":
    main()
