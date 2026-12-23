# SkyDesk — Implementation Progress

## Round 1 — Master Engineering Overhaul (`5bb876b`)
Delivered `conversation.rs`, `agent/` (`tools.rs`, `runtime.rs`), `info_tools.rs`, `diagnostics.rs`, `http.rs` GET + 2 MB cap, `execute_cancellable`, `wait_for_window`, `close_window`, initial UIA fallback, TTS stdout/stderr streaming, `Chat` & `Diagnostics` UI views, and 28 passing unit tests.

## Round 2 — Master Remediation
| Priority | Change | Files Changed | Verification |
| --- | --- | --- | --- |
| P1 | Persistent JSON-Lines UIA worker (`id` correlation, timeouts, crash restart, stderr logs, `read_focused_value`, graceful `shutdown()`) | `scripts/uia_bridge.py`, `src/uia_worker.rs`, `src/engine.rs`, `src/main.rs`, `src/ui.rs` | `run_acceptance.py` `persistent_uia` **PASS** (PID reused, `0.2 ms` warm ping, `393–728 ms` snapshots) + `uia_worker::tests::reuses_persistent_worker_and_shuts_down_cleanly` |
| P2 | Lightweight CDP browser adapter using stdlib + installed `websockets` (no Playwright download); tab-ID correlation; agent `browser_*` tools | `scripts/cdp_bridge.py`, `src/browser.rs`, `src/agent/tools.rs`, `src/main.rs` | `run_acceptance.py` `cdp_browser_fixture` **PASS** on `Edg/159.0.4402.78` against `tests/fixtures/acceptance.html` |
| P3 | Modular zero-key web search (DuckDuckGo Instant Answer + Wikipedia OpenSearch, deduplicated, snippet labeling) + `fetch_page` HTML text extractor | `src/info_tools.rs`, `src/agent/tools.rs` | `info_tools::tests::deduplicates_search_results_and_strips_html` |
| P4 | Explicit `ProviderCapabilities` + `select_vision_provider` + local Ollama VL auto-detection (`qwen3-vl:2b`); removed hardcoded `ai_provider != "gemini"` gate | `src/providers.rs`, `src/ai.rs`, `src/ui.rs` | `providers::tests::negotiates_vision_capabilities_explicitly` |
| P5 | Upgraded TTS worker protocol (`READY:<backend>`, `PONG`, `STATUS`, request-ID `STARTED`/`FINISHED`/`STOPPED`/`ERROR`, 10 s ack timeout, Piper/`piper_tts` detection, graceful `QUIT`) | `scripts/tts_worker.py`, `src/voice.rs`, `src/ui.rs` | `run_acceptance.py` `tts_protocol` **PASS** + `voice::tests::parses_tts_worker_events` |
| P6 | Repeatable local acceptance suite + HTML fixture + separate manual checklist | `tests/fixtures/acceptance.html`, `scripts/run_acceptance.py`, `docs/MANUAL_ACCEPTANCE.md` | All 3 automated suites PASS (`ACCEPTANCE_EXIT=0`) |
| P8 | Real cancellation in `TileWindows` loop + `EngineMsg::Cancelled` (`TaskStatus::Stopped`, never `Done`) + `type_text` UIA postcondition verification + `Export log` diagnostics button | `src/engine.rs`, `src/agent/tools.rs`, `src/ui.rs` | Verified via `cargo test` & release build |
