# SkyDesk — Architecture

## Overview
SkyDesk is a zero-cost, local-first Windows desktop AI agent written in **Rust (`eframe`/`egui 0.31.1` + native Win32)** with lightweight Python 3.11 workers for local speech and Windows UI Automation.

Target hardware: **Intel Core i7-1185G7 (4C/8T), 24 GB RAM, Intel Iris Xe, no dedicated GPU, Windows 11**.

## Execution Loop
```
Understand -> Remember -> Perceive -> Reason -> Act -> Verify -> Recover -> Communicate
```

## Module Map

| Module | Responsibility |
| --- | --- |
| `src/main.rs` | Application entry point, CLI `--screenshot` hook, module wiring |
| `src/ui.rs` | Always-on-top compact pill + panel (`Tasks`, `Notes`, `Chat`, `Diagnostics`), Settings, global hotkeys (`Ctrl+Space`, double-`Esc` kill switch), echo-guarded voice polling, TTS event polling |
| `src/conversation.rs` | Structured `ConversationStore` (`Role`, `Message`, `ToolCallRecord`, `ToolResultRecord`), `%LOCALAPPDATA%\SkyDesk\conversations.json` persistence, automatic compaction past 28 messages into `summary`, `pinned_facts`, `last_result_items` |
| `src/agent/tools.rs` | Typed `ToolCall`/`ToolResult` catalog, permission checks, execution + postcondition verification (`get_active_window`, `get_open_windows`, `get_desktop_state`, `uia_snapshot`, `uia_invoke`, `capture_screen`, `click`/`double_click`/`right_click` with Win32→UIA fallback, `type_text`, `press_keys`, `scroll`, `open_application` w/ `wait_for_window`, `switch_application`, `close_application` w/ `WM_CLOSE` verification, `open_url`, `tile_windows`, `get_weather`, `search_web`, `get_current_time`, `list_directory`, `search_files`, `read_file`) |
| `src/agent/runtime.rs` | Multi-step bounded loop (`MAX_AGENT_STEPS = 8`, `MAX_AGENT_DURATION = 45s`), live cancellation checks, feeds every `ToolResult` back into history, emits `AgentEvent` and records `diagnostics` timeline |
| `src/router.rs` | 10-category local-first intent router; deterministic math & simple greetings bypass cloud calls completely |
| `src/info_tools.rs` | Zero-key Open-Meteo `get_weather(location, day_offset)`, DuckDuckGo Instant Answer `search_web_info`, bounded local file tools blocking `.env`, `settings.json`, and credential paths |
| `src/ai.rs` | Multi-turn `ask_agent_step` + image-capable `ask_with_image`, structured response parsing, provider fallback with preserved conversation history |
| `src/providers.rs` | Strict zero-cost allowlist (Groq free tier, Google AI Studio Gemini free tier, OpenRouter `:free`, local Ollama CPU; excludes Cerebras & xAI Grok), error classification, cooldowns, session usage accounting |
| `src/http.rs` | Native `winhttp.dll` HTTP client (`GET` & `POST`), status-code propagation, 2 MB `MAX_RESPONSE_BYTES` cap |
| `src/engine.rs` | Local deterministic command parser/executor, real `execute_cancellable`, Tier 1 `uia_snapshot`/`uia_invoke` bridge with Win32→UIA fallback on `Action::ClickNamed`, GDI screenshot capture |
| `src/win.rs` | Win32 input/window/control APIs, `type_text_cancellable`, `list_open_windows`, `switch_to_window`, `close_window`, `wait_for_window`, `norm_to_screen` bounds/confidence validation, `sample_rect_luminance` |
| `src/cursor_overlay.rs` | Dedicated animated virtual cursor overlay using recovered Skydive speed & easing constants |
| `src/voice.rs` | Subprocess STT launcher (Parakeet INT8 ONNX or Windows SAPI) + `LocalTts` event-reporting worker (`READY`, `STARTED`, `FINISHED`, `STOPPED`, `ERROR`, `EXITED`) |
| `src/security.rs` | Windows DPAPI secret storage, `redact_secrets`, risk classifier (`PermissionLevel::ConfirmRequired`), global kill switch latch |
| `src/diagnostics.rs` | Secret-redacted 300-event ring buffer with per-turn IDs and `format_recent` |
| `src/input_monitor.rs` | Human-yield detection (pauses automation when the user moves the physical mouse/keyboard) |
| `src/theme.rs` | Visual tokens, scalloped cloud-blossom orb, adaptive luminance contrast |
| `src/settings.rs` | Persistent `%LOCALAPPDATA%\SkyDesk\settings.json` with DPAPI-encrypted keys |

## Python Workers (`scripts/`)
Synced automatically to `%LOCALAPPDATA%\SkyDesk\`:
- `scripts/parakeet_stt.py` — Local NVIDIA Parakeet TDT 0.6B v2 INT8 ONNX speech recognition (`onnx-asr`, CPU, no GPU required).
- `scripts/tts_worker.py` — Local TTS worker (Piper TTS when `.onnx` model is present, otherwise Windows SAPI) emitting explicit `READY`, `STARTED:<preview>`, `FINISHED`, `STOPPED`, and `ERROR:<msg>` events.
- `scripts/uia_bridge.py` — Windows UI Automation (`pywinauto`) JSON stdin/stdout bridge supporting `snapshot` and `invoke`.

## Security & Cost Controls
- Zero mandatory paid dependencies or billing accounts.
- `providers::is_free_model_allowed` rejects paid/trial-only providers (Cerebras, xAI Grok, legacy paid models).
- API keys are encrypted at rest with Windows DPAPI and scrubbed from diagnostics/logs via `security::redact_secrets`.
- Destructive commands and `close_application` require explicit confirmation unless disabled in settings.
- Double-`Esc` / Stop engages `security::engage_kill_switch()`, halting agent loops, typing loops, cursor overlay, and TTS playback.
