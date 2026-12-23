# SkyDesk — Testing & Verification

## Automated Unit Tests (`cargo test`)
Executed on Windows 11 (`rustc` / `cargo 1.100.1`, Intel Core i7-1185G7, 24 GB RAM).

Result: **28 passed, 0 failed, 0 ignored** (0.73 s).

Covered suites:
- `agent::tools::tests` (3): structured tool-call & final-reply parsing, immediate cancellation, invalid-tool rejection & confirmation gate on `close_application`.
- `agent::runtime::tests` (1): pre-cancelled `run_turn` emits `AgentEvent::Cancelled` immediately.
- `ai::tests` (1): JSON & fenced plan parsing.
- `conversation::tests` (3): multi-turn retention & compaction past 28 messages, multi-conversation & `last_result_items`, JSON round-trip persistence.
- `diagnostics::tests` (1): turn timeline recording & API-key redaction.
- `engine::tests` (4): command parsing, recovered cursor timing/speed ordering, Unicode titles/help, local time & screenshot helpers.
- `info_tools::tests` (2): sensitive-file blocking (`.env`, `settings.json`, credentials), temp directory listing.
- `input_monitor::tests` (1): human-yield toggle & self-inject guard.
- `providers::tests` (3): strict free-tier allowlist, HTTP error classification & cooldowns, waterfall skips unconfigured/paid providers.
- `router::tests` (2): local deterministic math without cloud calls, core category routing.
- `security::tests` (4): destructive risk classification, kill latch toggle, API key redaction, Windows DPAPI round-trip.
- `voice::tests` (1): `parse_tts_event` (`READY`, `STARTED`, `FINISHED`, `STOPPED`, `ERROR`, noise/empty).
- `win::tests` (1): `norm_to_screen` bounds & confidence validation.

## Python Worker Checks
- `python -m py_compile scripts\parakeet_stt.py scripts\tts_worker.py scripts\uia_bridge.py`: **exit 0**.
- Workers synced to `%LOCALAPPDATA%\SkyDesk\`.
- Prior measured Parakeet INT8 benchmark on `i7-1185G7`: model load `2,759 ms`, 2 s utterance inference `595 ms`.
- Prior live `uia_bridge.py` snapshot test: `{"ok": true, ...}` in `1,097 ms` (cold Python import).
- Live `tts_worker.py` `QUIT` smoke test: emitted `READY`, exited with code `0`.

## Release Build & Screenshot Check
- `cargo build --release`: **succeeded, 0 warnings** (`23.03 s`).
- `skydesk.exe --screenshot shots\v6_ready.png`: exited with code `0` (rendered cleanly).

## Acceptance Scenarios Status
Automated unit coverage verifies the core building blocks (context retention, compaction, tool loop, cancellation, verification primitives, UIA fallback, TTS events, error handling, DPAPI, free-tier policy). Live interactive acceptance scenarios requiring real multi-step GUI driving and live cloud quota consumption are **not claimed as passed** without manual execution on the user's desktop:

- **Test A (Weather follow-up "What about tomorrow?")**: Tool & multi-turn context implemented (`info_tools::get_weather(location, day_offset)` + `ConversationStore`). Manual live voice/LLM check pending.
- **Test B–E (Live screen understanding, Settings Personalization click, multi-step Chrome GitHub, correction)**: Infrastructure implemented (`capture_screen`, `uia_snapshot`/`uia_invoke`, Win32→UIA fallback, `last_result_items`). Live interactive run pending.
- **Test F (Speech reliability)**: Explicit event protocol implemented (`READY`/`STARTED`/`FINISHED`/`STOPPED`/`ERROR`). Live audio check pending.
- **Test G–H (Barge-in & multi-step cancellation)**: Echo guard, stop-word barge-in, `execute_cancellable`, `type_text_cancellable`, and kill switch implemented and unit-tested. Live run pending.
- **Test I–J (Provider failure & failed action recovery)**: Cooldown waterfall & non-verified error returns unit-tested. Live run pending.
