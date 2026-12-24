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
- **Gemini Live unified with TaskLedger, LoopGuard, Event-Driven Screenshots & One-Time Approvals:**
  - `poll_live()` now routes `plan_task`, `update_step`, `LoopGuard` (with stale-`obs_id` blocking!), and one-time expiring `ApprovalQueue` tokens (`Approve` / `Deny` UI banner + explicit spoken `"yes"`/`"no"`) through the same Rust state as typed commands.
  - Event-driven `ScreenScheduler` (`event_driven = true` default): **0 idle uploads**, captures immediately on new spoken instructions, window switches, and `350 ms` after mutating desktop tools (`needs_post_action_observation`).
  - Fixed `resolve_point()` to use `screen_perception::active_monitor()` instead of hardcoded primary monitor.
  - Fixed `close_application`: ordinary `WM_CLOSE` is `LowRisk` (no infinite approval loop); `force: true` requires one-time approval.
  - Fixed `scroll`: multi-tick `SendInput` wheel events at optional target `(norm_x, norm_y)`/`label`, verified via real before/after thumbnail diff (`diff >= 1.2`).
  - Fixed `type_text`: browser DOM fill (when `selector` given) → clipboard paste (`Ctrl+V`, preserving & restoring prior clipboard) → Unicode `SendInput` fallback, plus narrower `is_password_manager_title` so normal login pages still work.
  - Added dedicated `open_folder` tool (`explorer.exe` + window verification) instead of repeatedly double-clicking folder icons.
  - Added deterministic window-control tools (`maximize_window`, `minimize_window`, `restore_window`, `snap_window`) using Win32 `ShowWindow`/`SetWindowPos` verified via `IsZoomed`/`IsIconic`/`GetWindowRect`, and blocked lone modifier presses (e.g. bare `Win`) in `press_keys` so Search/Start never pops up accidentally.
  - Improved cursor calibration & targeting precision: shifted `cursor_sdf` apex squarely to `(HOT_X, HOT_Y)` (`0.0, 0.0` unit-tested), raised default capture resolution `768 -> 1024`, and attached compact background-fetched `UIA(handle=...): #id Role "Name"@(nx,ny)` normalized coordinate hints to screen snapshots.
  - Hardened Gemini Live longevity & zero-cost quota protection: added pure-stdlib RMS silence gating (`audioStreamEnd: true` after 1.25 s hangover instead of streaming 1.92 MB/min of silent PCM), serialized `ws.send` with `asyncio.Lock`, deferred `clientContent` frames during active `toolCall`→`toolResponse` handshakes, debounced `inputTranscription` captures (4.5 s cooldown) and `window_changed` captures (2.5 s cooldown, ignoring SkyDesk overlays), merged streaming transcript fragments into clean conversation turns, logged exact WebSocket `close_code`/`close_reason`, and added automatic session fallback notice to free local Parakeet STT on Free-tier quota exhaustion.
- **Native Gemini Live voice + live screen awareness (`models/gemini-live-1`):**
  - Verified live with real mic + speakers (`2.42 s` to `listening` via `RawOutputStream`).
  - Verified `clientContent.turns[].parts[].inlineData` (`turnComplete: false`) with real `768×432` JPEG frames (`9,156 bytes` → *"green ... forty-two"*) and normalized `0..1000` `norm_x`/`norm_y` coordinate accuracy (`(-1, 0) px` error on `1920×1080` at `150%` DPI with Per-Monitor DPI Awareness v2).
  - **Verified live Free-tier quota behavior (2026-12-23):** after the 8-minute user session, probing `models/gemini-live-1` returned WebSocket close code `1011`: *"You exceeded your current quota, please check your plan and billing details."* SkyDesk correctly stops Gemini Live & screen uploads immediately (strict zero-cost policy) and directs the user to local Parakeet voice + free AI instead of retrying or switching to paid services.
- **Serialized Desktop Action Controller, Adaptive Precision Perception & Precision Controls (2026-12-24):**
  - Centralized `DesktopActionController` (`src/agent/controller.rs`) enforces at most one executing mutating desktop action at a time across both Gemini Live and typed agent commands, with RAII `ExecGuard` lock release, unique `execution_id`/`observation_id` pairing, strict `EXECUTE -> SETTLE -> OBSERVE -> VERIFY` ordering (fresh screenshot sent **before** `toolResponse` to Gemini Live), semantic duplicate/tab-open rejection (6 s window), stale-observation rejection, oscillation detection, and read-only bypass.
  - Honest 3-state reporting on every `ToolResult`: `executed`, `observed`, `verified` / `verification_state` (`verified` | `unverified` | `failed` | `not_observed`).
  - Adaptive `CaptureMode` (`Idle`, `Normal`, `Precision` ~2 fps during drag/positioning, `Completion`) in `src/screen_perception.rs`.
  - Conservative scrolling (default `1` notch, max `6` via CDP `scroll_page` / `8` via Win32 `SendInput`), semantic `browser_open_tab` (duplicate-checked), `adjust_numeric` & `uia_set_range_value` (readback + wrong-direction check), geometry-guarded `drag_cancellable` (aborts + releases button if window moves/resizes), `browser_drag_drop`, and natural focus-checked Unicode keyboard typing (`typing_mode = "natural"`, `typing_delay_ms = 18`) with clipboard fallback.
  - Verified live via `scripts/run_reliability_acceptance.py` (Tests A–E PASS in real headless Edge), `scripts/run_form_acceptance.py` (Test F PASS), and `cargo test` (52/52 PASS, Tests G–I included).
- **SkyDesk 2.0 Real-Time Perception, Action Batching, File Uploads & Occlusion Guards (2026-12-24):**
  - **Browser uploads (`browser_upload_file`):** Real CDP `DOM.setFileInputFiles` works even on hidden `<input type="file">`, reads `accept`, dispatches `input`/`change`, and verifies filename + page text readback — **zero physical drag-and-drop**.
  - **Native file dialogs (`upload_file_dialog`):** Targets open `#32770` Open/Upload dialogs via UI Automation, enters the validated path, clicks Open, and verifies the dialog closed.
  - **Occlusion detection:** Browser `browser_element_state` (`elementFromPoint`) and Win32 `is_point_occluded` (`WindowFromPoint` + `GetAncestor(GA_ROOT)`) block drops onto windows/overlays covering the destination.
  - **Scroll-to-element & action batching:** `scroll_to_element` stops automatically once the target enters the viewport (`already_visible: true` no-op); `run_batch` runs 1–10 sequential local steps in one round-trip with inner permission escalation and adaptive verification.
  - **Long-running session continuity:** Enabled `contextWindowCompression: {"slidingWindow": {}}` in `scripts/gemini_live.py`, tracked `reconnect_count`, `frames_sent`, `frame_bytes_sent`, and `uptime_secs`, and added optional `continuous_vision_enabled` (`1.0 FPS` default / `2.0 FPS` Precision) alongside event-driven mode.
  - Verified live via `scripts/run_skydesk2_acceptance.py` (headless Edge) and `cargo test` (53/53 PASS).
- **SkyDesk 3.0 Tool Intelligence, Capability Registry & Application-Aware Automation (2026-12-24):**
  - Central capability registry (`src/agent/capabilities.rs`) covering real implemented tools, `AppKind` context detection (`Browser`, `FileManager`, `Dialog`, `Editor`, `Terminal`, `Unknown`), preferred tool routing, and automatic `[Recovery hint]` advice on failures.
  - Direct safe filesystem tools in `src/info_tools.rs`: `get_file_metadata`, `create_folder`, `copy_file`, `move_file`, `rename_file`, and `open_file` (overwrite protection, OS system-directory blocks, executable-open block, byte-size/existence verification).
  - Expanded CDP semantic browser tools: `browser_close_tab`, `browser_find_element`, `browser_select_option`, `browser_toggle_checkbox`, `browser_extract_content`.
  - Application context + preferred strategy injected into `agent/runtime.rs`; streamlined tool instructions in `scripts/gemini_live.py`.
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
