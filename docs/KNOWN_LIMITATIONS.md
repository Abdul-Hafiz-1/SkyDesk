# SkyDesk — Known Limitations

This file records real, verified limitations and intentional architectural trade-offs — never hiding gaps behind mocks or placeholder claims.

## Resolved in Master Remediation + Gemini Live Integration
The following previously listed limitations have been **implemented, integrated, and verified**:
- ~~No `gemini_live.py` duplex WebSocket audio worker~~ → Implemented `scripts/gemini_live.py` + `src/gemini_live.rs` pinned strictly to `models/gemini-live-1` over Google's official `BidiGenerateContent` WebSocket endpoint (`v1beta`). Verified via `scripts/test_gemini_live.py`: unit checks PASS (`26` SkyDesk tools declared, `3600 s` max session cap, quota/auth error classification, secret redaction), IPC lifecycle PASS (`ready`, `ping`, `status`, malformed JSON recovery, `set_muted`, `interrupt`, graceful `quit`), and live headless `--no-audio` test against `models/gemini-live-1` PASS (connected with DPAPI key, called `get_current_time`, accepted `tool_result`, completed turn). Parakeet STT and local TTS remain fully preserved as fallback options.
- ~~Cold-start Python overhead on every `uia_bridge.py` call~~ → Replaced with persistent JSON-Lines worker (`src/uia_worker.rs` + `scripts/uia_bridge.py`). Verified PID reuse (`0.2 ms` warm ping, `393–728 ms` snapshots vs `~1.1–1.4 s` cold import), malformed JSON recovery, crash restart, and graceful `quit`.
- ~~No browser-specific automation adapter~~ → Added lightweight CDP adapter (`scripts/cdp_bridge.py` + `src/browser.rs` + `browser_*` tools). Verified against headless Microsoft Edge `Edg/159.0.4402.78` and `tests/fixtures/acceptance.html`.
- ~~DuckDuckGo-only search snippets~~ → Modular multi-source zero-key search (DuckDuckGo Instant Answer + Wikipedia OpenSearch) + deduplication + `fetch_page` HTML text extractor.
- ~~Vision check hardcoded to `ai_provider == "gemini"`~~ → Explicit `ProviderCapabilities` + `select_vision_provider` + local Ollama VL detection (`qwen3-vl:2b`).
- ~~TTS worker lacking request IDs / backend status / ack timeout~~ → Upgraded `scripts/tts_worker.py` and `src/voice.rs` (`READY:<backend>`, `PONG`, `STATUS`, request-ID `STARTED`/`FINISHED`/`STOPPED`/`ERROR`, 10 s ack timeout, graceful `QUIT`).
- ~~No repeatable local GUI acceptance tests~~ → Added `tests/fixtures/acceptance.html`, `scripts/run_acceptance.py` (3/3 PASS), and `docs/MANUAL_ACCEPTANCE.md`.

## Remaining Real Limitations & Intentional Trade-offs
1. **Google Cloud Billing status cannot be verified from a raw API key alone:** SkyDesk enforces `models/gemini-live-1`, stops immediately on `429`/`RESOURCE_EXHAUSTED`/`billing` errors, and never enables billing or switches to paid models. To confirm no billing account is linked to your project, verify the plan column directly in **Google AI Studio → API keys** (do not treat a Google AI Pro subscription as API quota).
2. **Gemini Live two-way physical mic/speaker hardware acceptance not yet run interactively:** Headless `--no-audio` verified WebSocket setup, live `tool_call` (`get_current_time`), `tool_result`, and `turn_complete`, but live microphone capture, 24 kHz speaker playback, and real-time voice barge-in require interactive Windows hardware testing. Parakeet STT and local TTS are preserved until hardware tests pass.
3. **No token-by-token LLM streaming for text fallback:** `src/http.rs` and `src/ai.rs` fetch complete JSON responses to keep structured tool-call parsing deterministic and avoid extra crates.
4. **Piper `.onnx` voice model not bundled (intentional):** Uses offline Windows SAPI unless you place a `.onnx` voice in `%LOCALAPPDATA%\SkyDesk\voices\`.
5. **CDP browser automation requires `--remote-debugging-port=9222` on existing browsers:** Never kills or alters personal browser profiles; falls back honestly to UIA → Win32 → Vision.
6. **Local Ollama vision (`qwen3-vl:2b`) is optional & CPU-bound:** Slower than cloud Gemini Flash; invoked on demand only.
7. **Live multi-step desktop acceptance scenarios (A–J) remain manual:** Tracked honestly in [`MANUAL_ACCEPTANCE.md`](MANUAL_ACCEPTANCE.md) as `NOT EXECUTED`.
8. **Zero-key search scope:** DuckDuckGo Instant Answer + Wikipedia OpenSearch may miss brand-new or obscure pages without `fetch_page` / `browser_navigate`.
9. **No dedicated wake-word engine (intentional/optional):** Uses mic button, `Ctrl+Shift+Space`, or continuous listening while enabled.
