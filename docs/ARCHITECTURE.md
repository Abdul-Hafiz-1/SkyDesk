# SkyDesk — Architecture

## Overview
SkyDesk is a zero-cost, local-first Windows desktop AI agent written in **Rust (`eframe`/`egui 0.31.1` + native Win32)** with lightweight Python 3.11 workers for local speech, persistent Windows UI Automation, and optional CDP browser automation.

Target hardware: **Intel Core i7-1185G7 (4C/8T), 24 GB RAM, Intel Iris Xe, no dedicated GPU, Windows 11**.

## Automation Fallback Hierarchy
1. **Browser CDP (`src/browser.rs` + `scripts/cdp_bridge.py`)** — direct DOM navigation, inspection, click, fill, and verification when a browser exposes `--remote-debugging-port=9222`.
2. **Persistent Windows UI Automation (`src/uia_worker.rs` + `scripts/uia_bridge.py`)** — reused Python process with JSON-Lines request IDs, timeouts, crash recovery, and postcondition value reads.
3. **Win32 & Virtual Cursor (`src/win.rs` + `src/cursor_overlay.rs`)** — direct window/control lookup, cancellable typing, and Skydive-calibrated cursor animation.
4. **Tier 2 Vision (`src/ai.rs` + `src/providers.rs`)** — on-demand screenshot grounding via explicitly negotiated vision-capable provider (Gemini free tier OR optional local Ollama VL model such as `qwen3-vl:2b`).

## Module Map

| Module | Responsibility |
| --- | --- |
| `src/main.rs` | Application entry point, CLI `--screenshot` hook, module wiring |
| `src/ui.rs` | Always-on-top compact pill + panel (`Tasks`, `Notes`, `Chat`, `Diagnostics` + `Export log`), Settings, global hotkeys, honest `Stopped` vs `Done` status, TTS/voice event polling, graceful worker shutdown |
| `src/conversation.rs` | Structured `ConversationStore`, `%LOCALAPPDATA%\SkyDesk\conversations.json` persistence, automatic compaction past 28 messages, `pinned_facts`, `last_result_items` |
| `src/agent/tools.rs` | Typed tool catalog (`browser_*`, `uia_*`, `get_weather`, `search_web`, `fetch_page`, desktop/input/file tools), permission gate, cancellation checks, postcondition verification |
| `src/agent/runtime.rs` | Bounded loop (`MAX_AGENT_STEPS = 8`, `MAX_AGENT_DURATION = 45s`), feeds every `ToolResult` back into history, emits `AgentEvent` and diagnostics |
| `src/uia_worker.rs` | Persistent singleton UIA worker manager (monotonic IDs, timeouts, crash restart, stderr diagnostics, clean `shutdown()`) |
| `src/browser.rs` | Rust wrapper around `scripts/cdp_bridge.py` (`detect`, `navigate`, `inspect`, `click`, `fill`) |
| `src/providers.rs` | Free-tier allowlist, explicit `ProviderCapabilities` (`text`/`vision`/`tools`/`streaming`/`local`), `select_vision_provider`, cooldowns & session usage |
| `src/info_tools.rs` | Open-Meteo `get_weather`, multi-source zero-key `search_web_info` (DuckDuckGo Instant Answer + Wikipedia OpenSearch, deduplicated), `fetch_page_text` HTML extraction, safe bounded file tools |
| `src/ai.rs` | Multi-turn `ask_agent_step`, `has_vision_capability`, `detect_local_ollama_vision`, `ask_with_image` (Gemini + local Ollama VL) |
| `src/http.rs` | Native `winhttp.dll` HTTP client (`GET` & `POST`), status propagation, 2 MB `MAX_RESPONSE_BYTES` cap |
| `src/engine.rs` | Deterministic local command parser/executor, real `execute_cancellable`, Win32→UIA fallback |
| `src/win.rs` | Win32 APIs, `type_text_cancellable`, `list_open_windows`, `switch_to_window`, `close_window`, `wait_for_window`, `norm_to_screen`, `sample_rect_luminance` |
| `src/voice.rs` | Parakeet/SAPI STT launcher + upgraded `LocalTts` (`READY:<backend>`, `PONG`, `STATUS`, `STARTED`, `FINISHED`, `STOPPED`, `ERROR`, 10 s ack timeout, graceful `QUIT`) |
| `src/security.rs` | Windows DPAPI secret storage, `redact_secrets`, risk classifier, global kill switch latch |
| `src/diagnostics.rs` | Secret-redacted 300-event ring buffer with per-turn IDs and `format_recent` |

## Python Workers (`scripts/`) & Local Acceptance Suite
- `scripts/parakeet_stt.py` — Local NVIDIA Parakeet TDT 0.6B v2 INT8 ONNX STT (CPU, default preserved).
- `scripts/gemini_live.py` — Optional persistent async Gemini Live WebSocket worker (`models/gemini-live-1`, 16 kHz PCM in / 24 kHz PCM out, session resumption, 60-min max cap, stops immediately on quota/auth errors; routes all 26 tool calls through Rust permissions).
- `scripts/uia_bridge.py` — Persistent JSON-Lines UIA worker (`ping`, `snapshot`, `invoke`, `read_focused_value`, `quit`).
- `scripts/tts_worker.py` — Request-ID TTS worker (Piper auto-detection + Windows SAPI offline fallback).
- `scripts/cdp_bridge.py` — Lightweight CDP browser adapter over stdlib + `websockets`.
- `scripts/run_acceptance.py` + `tests/fixtures/acceptance.html` — Safe local acceptance test suite (no internet, no API quota, isolated headless browser profile).
