# SkyDesk — Implementation Progress

Baseline commit: `8fadf75` (preserved Rust + `eframe`/`egui` + Win32 + Parakeet INT8 ONNX).

## Completed Overhaul Items

| Audit ID | Change | Files Changed | Verification |
| --- | --- | --- | --- |
| AUD-01 | Built structured multi-turn `ConversationStore` with persistence (`conversations.json`), compaction/summarization past 28 messages, `pinned_facts`, `last_result_items`, and `Chat` / `New chat` UI view | `src/conversation.rs`, `src/ui.rs`, `src/ai.rs` | 3 unit tests in `conversation::tests` (compaction, multi-thread + `last_result_items`, JSON round-trip) |
| AUD-02 | Built bounded multi-step agent runtime (`MAX_AGENT_STEPS = 8`, `MAX_AGENT_DURATION = 45s`) and typed tool catalog (`agent::tools`) with execute→observe→verify→feed-back loop | `src/agent/mod.rs`, `src/agent/tools.rs`, `src/agent/runtime.rs`, `src/main.rs`, `src/ui.rs` | 4 unit tests (`agent::tools::tests` + `agent::runtime::tests`) |
| AUD-03 | Fixed `execute_cancellable` to check `cancel` and `security::is_killed()` before and during steps, plus `win::type_text_cancellable` | `src/engine.rs`, `src/win.rs` | `agent::tools::tests::respects_cancel_token_immediately` & `cancelled_before_step_zero_emits_cancelled` |
| AUD-04 | Added `list_open_windows`, `switch_to_window`, `close_window` (`WM_CLOSE` verification), and `wait_for_window` condition-based polling in `open_application` | `src/win.rs`, `src/agent/tools.rs` | Compiled & verified in unit tests |
| AUD-05 | Wired live Tier 1 UI Automation bridge (`uia_snapshot` / `uia_invoke` -> `scripts/uia_bridge.py`) into `engine.rs`, `Action::ClickNamed`, and `agent::tools` `click` fallback | `src/engine.rs`, `src/agent/tools.rs` | `py_compile` clean; prior live `uia_bridge.py` smoke test passed (`1,097 ms` cold) |
| AUD-06 | Upgraded `scripts/tts_worker.py` and `voice::LocalTts` to stream `READY`/`STARTED`/`FINISHED`/`STOPPED`/`ERROR` over stdout/stderr threads (removed `Stdio::null()`), wired `poll_tts()` and echo guard in `ui.rs` | `scripts/tts_worker.py`, `src/voice.rs`, `src/ui.rs` | `voice::tests::parses_tts_worker_events` + `py_compile` + live `tts_worker.py` smoke test |
| AUD-07 | Added zero-key `info_tools.rs` (Open-Meteo `get_weather`, DuckDuckGo Instant Answer `search_web_info`, safe bounded `list_directory`, `search_files`, `read_file_preview`) | `src/info_tools.rs`, `src/agent/tools.rs` | 2 unit tests (`blocks_sensitive_files`, `lists_temp_directory`) |
| AUD-08 | Added secret-redacted 300-event ring-buffered diagnostics timeline and `Diagnostics` view in UI dropdown | `src/diagnostics.rs`, `src/ui.rs`, `src/agent/runtime.rs` | `diagnostics::tests::records_turn_timeline_and_redacts_secrets` |
| AUD-09 | Refactored `src/http.rs` to support `GET` & `POST` with status propagation and 2 MB `MAX_RESPONSE_BYTES` cap | `src/http.rs` | Release & test build pass |
| AUD-10 | Preserved Parakeet INT8 ONNX (`scripts/parakeet_stt.py`), Windows DPAPI encryption, strict free-tier provider allowlist, custom virtual cursor overlay, and compact floating pill UI | Preserved existing files | All prior + new tests green |

## Additional Unit Tests Added
- `src/voice.rs`: `parses_tts_worker_events`
- `src/win.rs`: `norm_to_screen_validates_bounds_and_confidence`
- `src/agent/runtime.rs`: `cancelled_before_step_zero_emits_cancelled`
- `src/conversation.rs`: `json_round_trip_preserves_messages_and_results`

## Deferred / Not Yet Implemented
See [`KNOWN_LIMITATIONS.md`](KNOWN_LIMITATIONS.md) for the honest list of deferred optional capabilities (`gemini_live.py` duplex WebSocket, streaming LLM tokens, bundled Piper `.onnx` voice model, browser-specific automation adapter, and end-to-end live LLM acceptance runs).
