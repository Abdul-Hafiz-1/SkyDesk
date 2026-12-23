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
