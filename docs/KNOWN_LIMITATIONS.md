# SkyDesk — Known Limitations

This file records real, verified limitations and intentional architectural trade-offs — never hiding gaps behind mocks or placeholder claims.

## Verified Working Capabilities
- **Persistent task execution engine (`src/agent/ledger.rs` + `src/agent/runtime.rs`):**
  - Application-side `TaskLedger` persisted in `%LOCALAPPDATA%\SkyDesk\task_ledger.json` with `pending`/`executing`/`completed`/`failed`/`blocked` states, attempt counts, expected postconditions, and verification results.
  - Strict verification gate: actions with `ok=true, verified=false` NEVER mark a step `completed`.
  - Iterative `PERCEIVE → PLAN → ACT → OBSERVE → VERIFY → CONTINUE` loop with `LoopGuard` (blocks repeated failing actions), live **Pause / Resume / Stop**, `Plan` UI view, active-window context, and untrusted-data prompt-injection fencing (`security::fence_untrusted_data`).
- **Reliable browser form automation (`scripts/cdp_bridge.py` + `src/browser.rs`):**
  - `inspect_form` / `fill_form` handle text, email, date, textarea, `<select>` dropdowns, radio buttons, checkboxes, below-the-fold scrolling, parent-hidden conditional fields (`offsetParent !== null`), HTML5/ARIA validation errors, and full readback verification — **zero physical mouse movement (`moved_physical_cursor = false`)**.
  - Verified live via `scripts/run_form_acceptance.py` against headless Microsoft Edge `Edg/159.0.4402.78` (`FORM_EXIT=0`).
  - Consequential actions (`submit`, `pay`, `send`, `delete account`, `publish`) trigger `AWAITING_CONFIRMATION`.
- **Native Windows UI Automation semantic patterns (`scripts/uia_bridge.py` + `src/uia_worker.rs`):**
  - Supports `invoke_semantic`, `set_value` (`ValuePattern` + readback), `toggle` (`TogglePattern` + readback), `select` (`SelectionItemPattern` + readback), and `expand_collapse` (`ExpandCollapsePattern`) without moving the physical mouse when supported.
- **Native Gemini Live voice + live screen awareness (`models/gemini-live-1`):**
  - Verified live with real mic + speakers (`2.42 s` to `listening` via `RawOutputStream`).
  - Verified `clientContent.turns[].parts[].inlineData` (`turnComplete: false`) with real `768×432` JPEG frames (`9,156 bytes` → *"green ... forty-two"*) and normalized `0..1000` `norm_x`/`norm_y` coordinate accuracy (`(-1, 0) px` error on `1920×1080` at `150%` DPI with Per-Monitor DPI Awareness v2).
- **Zero-cost enforcement & privacy:** No paid APIs, billing, or credit-card providers; stops immediately on `429`/`RESOURCE_EXHAUSTED`; filters sensitive window titles; skips unchanged frames.

## Remaining Real Limitations & Intentional Trade-offs
1. **Shared physical pointer for Tier 3 coordinate fallback:** Tier 1 (`browser_semantic`) and Tier 2 (`windows_uia`) do **not** move the physical mouse. However, on custom-drawn / canvas / non-accessible controls where Tier 3 coordinate fallback (`shared_pointer`) is required, Windows shares one hardware cursor per desktop session. SkyDesk reports `moved_physical_cursor = true` honestly instead of claiming an independent cursor; **true independent pointer execution requires an isolated Windows desktop or VM (future option, not yet implemented)**.
2. **Global physical mouse suppression not enabled:** Because suppressing raw user mouse input risks trapping users on unexpected crashes, SkyDesk uses soft `human_yield` detection, explicit `● AUTO` indicators, rapid-click spam protection, and instant double-`Esc` emergency stop instead of locking hardware input.
3. **Google Cloud Billing status cannot be verified from a raw API key:** Confirm Free tier with no linked billing account directly in **Google AI Studio → API keys**.
4. **Native Windows UIA form acceptance test:** `scripts/uia_bridge.py` semantic pattern handlers are implemented and persistent PID reuse is verified (`0.1 ms` warm ping), but filling a full multi-field native Win32/UWP form app end-to-end remains a manual desktop test (no external native fixture app is bundled).
5. **Custom JS-only browser widgets / shadow DOM / iframes:** `inspect_form` / `fill_form` handle standard HTML + ARIA forms cleanly; cross-origin iframes and closed shadow roots fall back to keyboard/UIA/visual interaction.
6. **Piper `.onnx` voice model not bundled (intentional):** Uses offline Windows SAPI unless you place a `.onnx` voice in `%LOCALAPPDATA%\SkyDesk\voices\`.
7. **CDP requires `--remote-debugging-port=9222` on existing personal browsers:** Never alters/kills user browser profiles.
8. **Live interactive scenarios A–J remain in [`MANUAL_ACCEPTANCE.md`](MANUAL_ACCEPTANCE.md) as `NOT EXECUTED`.**
