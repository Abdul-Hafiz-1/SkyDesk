# SkyDesk — Engineering Audit (Baseline Overhaul)

## Scope
Verified directly against the live source tree in `src/` and `scripts/` at commit `8fadf75`.

## Findings

| ID | Severity | Area | Existing Implementation | Actual Behaviour & Problem | Files Affected | Correction |
| --- | --- | --- | --- | --- | --- | --- |
| AUD-01 | **Critical** | Conversation memory | `src/ai.rs` sends `[system, user]` only | Every turn forgets all prior context; follow-ups ("What about tomorrow?", "the second one") fail | `src/ai.rs`, `src/ui.rs` | Add `src/conversation.rs` with typed messages, tool call/result entries, bounded window, summarization, and multi-conversation JSON persistence |
| AUD-02 | **Critical** | Agent runtime | Single JSON `{"reply","command"}` in `src/ai.rs` | Cannot execute sequential multi-step tool calls, inspect results, or re-plan on failure | `src/ai.rs`, `src/engine.rs`, `src/ui.rs` | Build `src/agent/` (`tools.rs`, `runtime.rs`, `verifier.rs`) with typed tool schemas, max-step/time budgets, and execute→observe→verify→reason loop |
| AUD-03 | **Critical** | Cancellation | `execute_cancellable` (`src/engine.rs:861`) | Checks `cancel` once, discards it (`let _ = cancel;`); multi-step/sleep/input actions cannot abort mid-flight | `src/engine.rs`, `src/win.rs` | Thread `&AtomicBool` + `security::is_killed()` through every step, dynamic wait, typing loop, and click |
| AUD-04 | **Critical** | Verification | `engine::execute` returns `Ok` right after `spawn()` | Marks `Open`, `Click`, and `TileWindows` completed without checking if a window/change appeared | `src/engine.rs`, `src/win.rs` | Add `wait_for_window`, `list_open_windows`, `switch_to_window`, `close_window`, and postcondition checks before reporting completion |
| AUD-05 | **High** | Tier 1 UIA | `scripts/uia_bridge.py` exists standalone | Never invoked from `src/engine.rs`; modern UWP/Settings/Chromium controls fail | `src/engine.rs`, `src/agent/tools.rs` | Add Rust `uia_snapshot` / `uia_invoke` client inside `src/engine.rs` calling `scripts/uia_bridge.py` with timeouts & target validation |
| AUD-06 | **High** | TTS lifecycle | `LocalTts` (`src/voice.rs:99-100`) uses `Stdio::null()` | App never knows if speech started, finished, or errored; silent speech failures | `src/voice.rs`, `scripts/tts_worker.py` | Emit `STARTED`/`FINISHED`/`ERROR`/`STOPPED`, read stdout/stderr on worker threads, expose authoritative `VoiceLifecycle` state |
| AUD-07 | **High** | Info tools | Only `Action::Time` (spawns PowerShell!) | No live `get_weather`, `search_web`, `list_directory`, `search_files`, `read_file` | `src/info_tools.rs`, `src/http.rs` | Add native Rust `http::get_text` + zero-key Open-Meteo weather, DuckDuckGo search, native local clock, and safe sandboxed file tools |
| AUD-08 | **High** | Diagnostics | Ad-hoc activity strings | No turn IDs or structured timeline linking prompt→provider→tool→verify→TTS | `src/diagnostics.rs` | Add secret-redacted ring-buffered structured turn logger |
| AUD-09 | **Medium** | HTTP safety | `src/http.rs` POST only, unbounded body | Cannot run GET info tools; large responses could allocate excessively | `src/http.rs` | Add `get_text` with 2 MB response-size cap and status code propagation |
| AUD-10 | **Low** | Preserved working items | `scripts/parakeet_stt.py`, `security.rs` DPAPI, `providers.rs` allowlist, `cursor_overlay.rs`, `ui.rs` v4 pill | Already working and verified | — | **Preserved**; integrated into the new runtime |

## Verification Method
- Unit tests (`cargo test`) covering conversation persistence/compaction, agent loop sequencing/limits/cancellation/verification, weather/search/file tool parsing & validation, TTS protocol parsing, diagnostics redaction, and provider fallback with preserved history.
- Windows release build (`cargo build --release`) and live runtime smoke checks.
