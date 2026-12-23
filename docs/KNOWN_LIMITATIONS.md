# SkyDesk — Known Limitations

This file records real, verified gaps rather than hiding them behind mocks or placeholder claims.

1. **No `gemini_live.py` duplex WebSocket audio worker yet:** Voice currently uses local Parakeet INT8 ONNX STT (or Windows SAPI) → text agent runtime → local TTS (`tts_worker.py`). Native Gemini Live bidirectional audio streaming is not yet implemented.
2. **No token-by-token streaming from LLMs:** `src/http.rs` and `src/ai.rs` fetch complete JSON responses to prioritize valid structured tool-call parsing and zero external crate bloat (`winhttp.dll` FFI).
3. **Piper `.onnx` voice model not bundled:** `scripts/tts_worker.py` uses Piper TTS if a local voice model is placed in `%LOCALAPPDATA%\SkyDesk\`, and falls back to Windows SAPI voices otherwise (zero cost, offline).
4. **No browser-specific automation adapter (CDP/Playwright):** Browser actions rely on URL launching, keyboard shortcuts, Win32, UI Automation (`scripts/uia_bridge.py`), and optional Tier 2 Gemini screenshot vision.
5. **Cold-start latency on `uia_bridge.py`:** Each `uia_snapshot` / `uia_invoke` call spawns a short-lived Python process (`~1.1 s` cold import on `i7-1185G7`). Keeping a persistent UIA daemon would cut repeat calls further.
6. **Live Tier 2 screenshot vision requires a free Gemini API key:** Groq's free text models do not perform vision grounding. When no Gemini key is configured, `capture_screen` saves and returns the screenshot path honestly rather than pretending to understand it.
7. **Live desktop acceptance tests (A–J) require interactive verification:** Unit tests and release build pass on this machine, but real multi-step GUI workflows against live websites and live free-tier quotas were not automatically executed to avoid consuming quota or disturbing the user's open desktop apps.
8. **DuckDuckGo Instant Answer search scope:** `info_tools::search_web_info` uses the zero-key DuckDuckGo Instant Answer JSON API, which is fast and free but returns thinner results than a full web crawler for obscure or very recent queries.
9. **No dedicated wake-word engine:** Hands-free activation uses the mic button, `Ctrl+Shift+Space`, or continuous STT when listening is turned on; Parakeet is used for utterance transcription, not as a wake-word detector.
