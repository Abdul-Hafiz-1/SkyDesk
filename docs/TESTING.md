# SkyDesk — Testing & Verification

## Automated Unit Tests (`cargo test`)
Executed on Windows 11 (`rustc` / `cargo 1.100.1`, Intel Core i7-1185G7, 24 GB RAM).

Result: **46 passed, 0 failed, 0 ignored**, 0 warnings (`1.65 s`).

Additional reliability-patch tests:
- `agent::approval::tests` (3): one-time approval token consumption, wrong-ID rejection, 60 s expiry, explicit yes/no parsing.
- `agent::ledger::tests` (3): verification gate, JSON persistence, `LoopGuard` stale-`obs_id` rejection, `InteractionTier` honesty.
- `agent::tools::tests` (4): ordinary `close_application` (`WM_CLOSE`) is `LowRisk`, `force: true` requires confirmation, `needs_post_action_observation` classification, cancellation.
- `screen_perception::tests` (5): event-driven mode sends 0 idle frames and fires on `request_capture_in(0)`.

Additional agent-upgrade tests:
- `agent::ledger::tests` (3): verification gate (`ok=true, verified=false` stays pending), JSON persistence round-trip, `LoopGuard` blocks repeated failures, `InteractionTier` honestly reports `moved_physical_cursor`.
- `security::tests` (1): `fence_untrusted_data` isolation & `is_consequential_action` approval flagging.

## Real Browser Form Acceptance (`scripts/run_form_acceptance.py`)
Executed locally against `tests/fixtures/form_acceptance.html` on headless Microsoft Edge (`Edg/159.0.4402.78`, isolated temp profile, zero API quota):
- `FORM_EXIT=0` — **PASS**:
  - `below_fold_detected`: `true` (`#notes` below 950 px spacer)
  - `conditional_fields_added`: `1` (`#company-name` dynamically revealed on selecting `"Company"`)
  - `validation_error_caught_and_recovered`: `true` (`not-an-email` flagged invalid → `verified: false` → fixed with `ada@example.com` → `verified: true`)
  - `missing_required_caught`: `true` (`company-name`)
  - `physical_cursor_unmoved`: `true` (`GetCursorPos` identical before/after, `moved_physical_cursor: false`)
  - `auto_submit_prevented`: `true` (`document.title != "SUBMITTED"`)

## Core Local Acceptance (`scripts/run_acceptance.py`)
- `CORE_EXIT=0` — `persistent_uia` **PASS** (PID `21364`, warm ping `0.1 ms`), `tts_protocol` **PASS**, `cdp_browser_fixture` **PASS**.

Suites include:
- `agent::tools::tests` (3): structured tool-call & final-reply parsing, immediate cancellation, invalid-tool rejection & confirmation gate on `close_application`.
- `agent::runtime::tests` (1): pre-cancelled `run_turn` emits `AgentEvent::Cancelled` immediately.
- `ai::tests` (1): JSON & fenced plan parsing.
- `conversation::tests` (3): multi-turn retention & compaction, multi-conversation & `last_result_items`, JSON round-trip persistence.
- `diagnostics::tests` (1): turn timeline recording & secret redaction.
- `engine::tests` (4): command parsing, recovered cursor timing/speed ordering, Unicode titles/help, local time & screenshot helpers.
- `info_tools::tests` (3): sensitive-file blocking, temp directory listing, search result deduplication & HTML stripping.
- `input_monitor::tests` (1): human-yield toggle & self-inject guard.
- `providers::tests` (4): strict free-tier allowlist, HTTP error classification & cooldowns, waterfall skips unconfigured/paid, **explicit vision capability negotiation**.
- `router::tests` (2): local deterministic math, core category routing.
- `security::tests` (4): destructive risk classification, kill latch toggle, API key redaction, Windows DPAPI round-trip.
- `uia_worker::tests` (1): **live persistent worker PID reuse, unique request IDs, bad-command survival, graceful shutdown**.
- `voice::tests` (1): upgraded `parse_tts_event` (`READY:<backend>`, `PONG`, `STATUS`, request-ID `STARTED`/`FINISHED`/`STOPPED`/`ERROR`, legacy compatibility).
- `win::tests` (1): `norm_to_screen` bounds & confidence validation.

## Local Automated Acceptance Suite (`scripts/run_acceptance.py`)
Executed locally with **zero internet calls, zero API quota usage, and zero disruption to personal browser profiles/apps**:

`ACCEPTANCE_EXIT=0` — **3/3 PASS**

| Suite | Result | Real Measured Numbers |
| --- | --- | --- |
| `persistent_uia` | **PASS** | Same PID `6112` reused; cold ping `1,408.1 ms` → warm ping **`0.2 ms`**; snapshot #1 `737.9 ms`, snapshot #2 `728.4 ms` (15 elements); malformed JSON recovered; graceful `quit` exit `0` |
| `tts_protocol` | **PASS** | `READY:sapi`, `PING:42` → `PONG:42:sapi`, `STATUS:sapi:none`, unknown cmd → `ERROR`, graceful `QUIT` exit `0` |
| `cdp_browser_fixture` | **PASS** | Microsoft Edge `Edg/159.0.4402.78` headless temp profile; `navigate` → `inspect` (4 elements) → `fill` `"SkyDesk"` → `click` `#submit-btn` → `wait_for` verified `GREETED:SkyDesk` → `click` `"Increment"` → `wait_for` verified `1` |

*(Earlier acceptance run #1 on PID `12592` also measured cold ping `1,191.3 ms`, warm ping `0.2 ms`, snap #1 `487.0 ms`, snap #2 `393.2 ms`.)*

- `screen_perception::tests` (4): aspect-ratio resize (`1920×1080 → 768×432`), thumbnail MAD change detection & valid JPEG encoding header, multi-monitor negative-offset normalization, sensitive-window filter.
- `win::tests` (2): `norm_to_screen` bounds & confidence validation, virtual-desktop bounds/DPI scale/sensitive-title/click-spam guard.
- `gemini_live::tests` (1): `parse_live_event` safe JSON IPC parsing.

## Live Screen Awareness Probe (`scripts/test_gemini_live_vision.py`)
Verified directly against `models/gemini-live-1` using the user's DPAPI-stored Google AI Studio Free-tier key (no secrets printed):
- `realtimeInput.mediaChunks(png)` → model replied *"Sorry, I'm not able to see any images you send."*
- `realtimeInput.video(png)` → model replied *"Sorry, I'm not able to see any image you sent."*
- **`clientContent.turns[].parts[].inlineData` (`turnComplete: false`)** → **`frame_ack: true`, replied `"Blue."`, `LIVE_VISION_EXIT=0`!**

## Gemini Live Verification (`scripts/test_gemini_live.py`)
Executed against `models/gemini-live-1` using the user's DPAPI-stored Google AI Studio key (key never printed or committed):

`LIVE_TEST_EXIT=0` — **3/3 PASS**

| Suite | Result | Details |
| --- | --- | --- |
| `unit_helpers` | **PASS** | `26` SkyDesk tool declarations, strictly pinned `models/gemini-live-1`, `3600 s` (60 min) cap, quota/auth error classifier, secret redaction |
| `ipc_lifecycle` | **PASS** | `ready`, `ping`, `status` (`dpapi:settings.json`), malformed JSON recovery, `set_muted`, `interrupt`, graceful `quit` exit `0` |
| `live_connect_and_tool_call` | **PASS** | Headless `--no-audio` live WebSocket connect → `get_current_time` `tool_call` → `tool_result` → `turn_complete` (7 events) |

*(Note: physical two-way mic/speaker audio, acoustic barge-in, live quota exhaustion, and confirming no Cloud Billing account is attached in Google AI Studio console cannot be verified in headless mode and remain for manual interactive verification.)*

## Python Compile Check & Release Build
- `python -m py_compile scripts\parakeet_stt.py scripts\tts_worker.py scripts\uia_bridge.py scripts\cdp_bridge.py scripts\run_acceptance.py`: **exit 0**.
- `cargo build --release`: **succeeded, 0 warnings** (`1m 29s`).
- Python workers synced to `%LOCALAPPDATA%\SkyDesk\`.

## Manual Acceptance Scenarios (NOT EXECUTED)
Live web/browser/mic/speaker/external-quota scenarios A–J are tracked separately in [`MANUAL_ACCEPTANCE.md`](MANUAL_ACCEPTANCE.md) and are **not claimed as passed**.
