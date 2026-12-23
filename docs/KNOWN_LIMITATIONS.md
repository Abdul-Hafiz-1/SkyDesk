# SkyDesk — Known Limitations

This file records real, verified limitations and intentional architectural trade-offs — never hiding gaps behind mocks or placeholder claims.

## Verified Working Capabilities
- **Native Gemini Live voice + silent live screen awareness (`models/gemini-live-1`):**
  - Voice worker (`scripts/gemini_live.py` + `src/gemini_live.rs`) verified live with real mic + speakers (`2.42 s` from launch to `listening` after replacing `numpy` with `sounddevice.RawOutputStream`).
  - **Key protocol discovery on the user's Free-tier key:** `realtimeInput.mediaChunks` and `realtimeInput.video` returned *"Sorry, I'm not able to see any images you send."* on `models/gemini-live-1`, whereas **`clientContent.turns[].parts[].inlineData` (`turnComplete: false`)** works natively! Verified end-to-end via `scripts/test_gemini_live_vision.py` (`frame_ack: true`, replied `"Blue."`, exit `0`).
  - Live screen perception (`src/screen_perception.rs`): multi-monitor enumeration, native Win32 GDI capture, aspect-preserving `768px`-class JPEG compression (quality `72`), 32×18 grayscale thumbnail MAD change detection (skips unchanged frames), sensitive-window privacy filter (password managers, sign-in, credentials, incognito), configurable interval (default `2000 ms`), quota-aware pause, and clear **`● SCREEN LIVE`** badge on the compact HUD.
- **Full Win32 mouse/keyboard/drag control (`src/win.rs` + `src/agent/tools.rs`):** `move_mouse`, `click`, `double_click`, `right_click`, `scroll`, `type_text` (with sensitive-window confirmation gate + UIA value readback), `press_key`, `hotkey`, `drag` (cancellable, guaranteed button release), `verify_screen_change`, virtual-desktop bounds validation (multi-monitor negative offsets), DPI scale reporting, and click-spam guard.
- **Persistent UIA worker (`src/uia_worker.rs` + `scripts/uia_bridge.py`):** PID reuse (`0.2 ms` warm ping, `393–728 ms` snapshots), crash recovery, graceful `quit`.
- **Lightweight CDP browser adapter (`src/browser.rs` + `scripts/cdp_bridge.py`):** Verified against headless Microsoft Edge `Edg/159.0.4402.78` and `tests/fixtures/acceptance.html`.
- **Multi-source zero-key search (`src/info_tools.rs`):** DuckDuckGo Instant Answer + Wikipedia OpenSearch + deduplication + `fetch_page`.
- **Explicit vision capability negotiation (`src/providers.rs` + `src/ai.rs`):** Text-only models never masquerade as vision models; Gemini free tier or local Ollama VL (`qwen3-vl:2b`) negotiated explicitly.
- **TTS worker protocol (`scripts/tts_worker.py` + `src/voice.rs`):** Request-ID acknowledgements, backend status, 10 s timeout, graceful `QUIT`.

## Remaining Real Limitations & Intentional Trade-offs
1. **Google Cloud Billing status cannot be verified from a raw API key:** Confirm directly in **Google AI Studio → API keys** that your project shows Free tier with no linked billing account (a Google AI Pro subscription does not provide API quota).
2. **JPEG frame transmission vs PNG probe:** `scripts/test_gemini_live_vision.py` verified `clientContent.inlineData` live using a synthetic `image/png` frame. `ScreenScheduler` encodes real desktop frames as `768px`-class JPEG (`image/jpeg`, quality `72`); an interactive live test sending real desktop JPEGs during an active voice conversation should still be run after launch to confirm audio continuity + JPEG recognition on your Free-tier quota.
3. **Continuous screen sharing consumes Free-tier Live quota faster:** Default interval is `2000 ms` with change detection skipping redundant frames and default `screen_share_enabled = false` for privacy. On `429`/`RESOURCE_EXHAUSTED`, uploads stop immediately (`paused_quota = true`).
4. **Full desktop drag-and-drop & multi-monitor live verification:** Coordinate validation, negative-offset math, click-spam guard, and sensitive-title filter are unit-tested; live drag-and-drop on a physical secondary monitor was not executed on this single-monitor setup.
5. **No token-by-token LLM streaming for text fallback:** Intentional to preserve deterministic tool-call JSON parsing without extra crate bloat.
6. **Piper `.onnx` voice model not bundled (intentional):** Uses offline Windows SAPI unless you place a `.onnx` voice in `%LOCALAPPDATA%\SkyDesk\voices\`.
7. **CDP browser automation requires `--remote-debugging-port=9222` on existing user browsers:** Never kills or alters personal browser profiles; falls back to UIA → Win32 → Vision.
8. **Live multi-step acceptance scenarios (A–J) remain manual:** Listed in [`MANUAL_ACCEPTANCE.md`](MANUAL_ACCEPTANCE.md) as `NOT EXECUTED`.
