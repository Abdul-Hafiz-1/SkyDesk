# Architecture

SkyDesk uses a **hybrid native Rust + targeted Python worker** design:

## Native Rust Core (`src/`)
- `main.rs` — Viewport creation (top-center compact pill by default), CLI `--screenshot` harness.
- `ui.rs` — Floating HUD, expandable composer, adaptive-contrast subtitle pill (`L = 0.299R + 0.587G + 0.114B`, hysteresis `±18`), settings, task history, safety confirmation prompt.
- `theme.rs` — Sky frosted glass palette, 7-lobe overlapping-circle blossom orb, rounded-triangle glyph, shimmer, waveform.
- `cursor_overlay.rs` — Dedicated transparent click-through topmost Win32 layered window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) with SDF rounded-triangle cursor, white rim, click ripple, and `CancelAndHide` queue flush.
- `router.rs` — 10-category intent classifier + safe deterministic local math evaluator.
- `engine.rs` — Tier 0 direct commands, `parse_chain` multi-step splitter, Tier 1 Win32/UIA dispatch, Tier 2 vision dispatch.
- `win.rs` — Native Win32 input (`SendInput`), GDI `BitBlt` PNG capture & small-rect luminance sampler, `winmm.dll` synthesized WAV chimes, window tiling, virtual-screen coord normalization (`norm_to_screen`).
- `http.rs` — Zero-dependency `winhttp.dll` HTTP/HTTPS client with `4,500 ms` hard timeout and structured HTTP status codes.
- `providers.rs` — Free-tier-only allowlist (explicitly excluding Cerebras & Grok/xAI), HTTP `429/401/403/400/5xx` error classifier, cooldown tracker, usage counters, waterfall builder.
- `ai.rs` — Normalized request/response adapter (`groq`, `gemini`, `openrouter`, `ollama`) and Tier 2 vision call.
- `security.rs` — Windows DPAPI encryption (`CryptProtectData` / `CryptUnprotectData`), secret redactor, destructive-action permission classifier, global kill-switch latch.
- `input_monitor.rs` — Quiet-period guard (`pointerQuietPeriodMs`, `keyboardQuietPeriodMs`, `clickQuietPeriodMs`).
- `voice.rs` — Subprocess managers for `parakeet_stt.py`, Windows `System.Speech`, and `tts_worker.py`.
- `settings.rs` — JSON persistence at `%LOCALAPPDATA%\SkyDesk\settings.json` with automatic DPAPI migration for API keys.

## Python Workers (`scripts/`)
- `parakeet_stt.py` *(preserved core)* — `nemo-parakeet-tdt-0.6b-v2` INT8 ONNX with adaptive RMS VAD, 300 ms pre-roll, 550 ms end-of-utterance, `--list-devices`, and `--device <index>`.
- `tts_worker.py` — Offline Piper TTS with Windows SAPI fallback and instant barge-in `STOP`.
- `uia_bridge.py` — `pywinauto` (`backend="uia"`) compact numbered JSON snapshot & validated target invocation.
