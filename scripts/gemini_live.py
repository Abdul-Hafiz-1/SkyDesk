"""
Persistent asynchronous Gemini Live voice worker for SkyDesk.
Model strictly pinned to `models/gemini-live-1` on Google AI Studio Free-tier.

Security & Zero-Cost Policy:
- API key is read from GOOGLE_API_KEY / GEMINI_API_KEY env var OR decrypted via
  Windows DPAPI from %LOCALAPPDATA%\\SkyDesk\\settings.json. NEVER logged or echoed.
- Never switches to paid models or enables billing.
- Stops immediately on quota exhaustion (429 / RESOURCE_EXHAUSTED / billing errors).
- NEVER executes OS/desktop tools directly: every tool call is forwarded over IPC
  to Rust so SkyDesk's permission checks, kill switch, and verifiers always apply.

Structured stdout IPC (JSON Lines only; diagnostics go to stderr):
  IN  commands (stdin):
    {"id":1,"cmd":"ping"}
    {"id":2,"cmd":"status"}
    {"id":3,"cmd":"connect","max_session_minutes":60}
    {"id":4,"cmd":"disconnect"}
    {"id":5,"cmd":"send_text","text":"hello"}
    {"id":6,"cmd":"set_muted","muted":true}
    {"id":7,"cmd":"interrupt"}
    {"id":8,"cmd":"tool_result","call_id":"...","name":"...","result":{...}}
    {"id":9,"cmd":"quit"}

  OUT events (stdout):
    {"event":"ready","model":"models/gemini-live-1","audio_in_hz":16000,"audio_out_hz":24000}
    {"event":"ack","id":1,"ok":true,...}
    {"event":"state","state":"connecting|connected|listening|speaking|reconnecting|stopped|error","detail":"..."}
    {"event":"input_transcript","text":"..."}
    {"event":"output_transcript","text":"..."}
    {"event":"turn_complete"}
    {"event":"interrupted"}
    {"event":"tool_call","call_id":"...","name":"...","args":{...}}
    {"event":"session_warning","remaining_secs":300}
    {"event":"session_limit_reached","elapsed_secs":3600}
    {"event":"quota_exhausted","detail":"..."}
    {"event":"auth_error","detail":"..."}
    {"event":"resumption_updated","resumable":true}
    {"event":"error","detail":"..."}
"""

import argparse
import array
import asyncio
import base64
import collections
import ctypes
import ctypes.wintypes
import json
import math
import os
import re
import sys
import threading
import time

ALLOWED_BIDI_MODELS = (
    "models/gemini-3.8-live",
    "models/gemini-live-1",
    "models/gemini-4-live",
)
PINNED_MODEL = "models/gemini-3.8-live"

# Tools that return read-only evidence the model genuinely needs BEFORE continuing speech.
# All other tools on Gemini 3.8/4 Live default to NON_BLOCKING so conversation stays fluid!
BLOCKING_TOOL_NAMES = {
    "get_active_window",
    "get_open_windows",
    "get_desktop_state",
    "get_desktop_context",
    "get_desktop_sync_state",
    "uia_snapshot",
    "capture_screen",
    "verify_screen_change",
    "inspect_dialog",
    "get_task_status",
    "get_task_progress",
    "verify_task_result",
    "request_observation",
    "chess_read_board",
    "chess_legal_moves",
    "uia_inspect_dropdown",
    "browser_list_accounts",
    "query_recycle_bin",
    "get_timer_status",
    "understand_app",
    "uia_scroll_containers",
    "uia_inspect_hierarchy",
    "get_file_metadata",
    "get_current_time",
    "get_weather",
    "search_web",
    "application_search",
    "application_resolve",
    "application_list_running",
    "list_windows",
    "inspect_window",
    "get_window_state",
    "get_window_bounds",
    "lookup_procedure",
    "research_procedure",
}
INPUT_SAMPLE_RATE = 16000
OUTPUT_SAMPLE_RATE = 24000
CHUNK_FRAMES = 800  # 50 ms @ 16 kHz (halved from 100 ms for lower framing latency)
LOCAL_HANGOVER_SECS = 0.40  # 400 ms (reduced from 1.25 s — saves 850 ms every turn!)
SERVER_SILENCE_DURATION_MS = 500
SERVER_PREFIX_PADDING_MS = 120
DEFAULT_MAX_SESSION_MINUTES = 60
MAX_RECONNECT_ATTEMPTS = 3

WS_ENDPOINT = (
    "wss://generativelanguage.googleapis.com/ws/"
    "google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
)

SYSTEM_INSTRUCTION = (
    "You are SkyDesk, a concise, helpful, honest Windows desktop voice assistant. "
    "Use the provided tools for real desktop actions, current weather, web search, "
    "webpage reading, browser control, and file inspection. "
    "For multi-step requests, ALWAYS call `plan_task` first and update steps with `update_step` as postconditions are verified. "
    "For complex autonomous multi-step workflows (e.g. comparing docs with local files, parallel inspections, build/verify loops), "
    "delegate the DAG to SkyDesk's independent local execution engine via `delegate_task`, keep conversing naturally while workers run, "
    "and supervise with `get_task_status`, `get_task_progress`, `pause_task`, `resume_task`, `cancel_task`, `redirect_task`, "
    "`request_observation`, and `verify_task_result`. "
    "To open a folder, use `open_folder`. To CREATE/COPY/MOVE/RENAME/INSPECT files, ALWAYS use direct filesystem tools "
    "(`create_folder`, `copy_file`, `move_file`, `rename_file`, `get_file_metadata`, `open_file`) — NEVER drag files inside File Explorer! "
    "For browsers, use semantic CDP tools (`browser_open_tab`, `browser_close_tab`, `browser_find_element`, `browser_select_option`, `browser_toggle_checkbox`, `browser_fill_form`, `browser_upload_file`, `browser_extract_content`, `scroll_to_element`) before coordinates! "
    "If a tool fails and returns `[Recovery hint]`, follow that alternative strategy instead of repeating the same call. "
    "To maximize, minimize, restore, or snap a window, ALWAYS call `maximize_window`, `minimize_window`, `restore_window`, or `snap_window` — "
    "NEVER press Win+Up, Win+Q, Win+S, Win+X, or Alt+Space hotkeys! "
    "SPEED & BATCHING RULE: For low-risk deterministic workflows and multi-field forms, execute them in ONE fast batch using "
    "`browser_fill_form`, `uia_fill_form`, or `run_batch` — do NOT pause after every single field! "
    "Only stop to inspect a fresh `[Screen snapshot]` between uncertain Tier 3 coordinate clicks, drags, or consequential actions. "
    "To open a browser tab, ALWAYS use `browser_open_tab` (never call `open_url` twice). "
    "For numeric inputs, sliders, or +/- counters, ALWAYS prefer `adjust_numeric` or `uia_set_range_value` — NEVER burst-click `+` or `-`! "
    "For scrolling, ALWAYS start with `amount=1` (conservative single notch) and observe the result before scrolling again. "
    "For drag-and-drop, prefer `browser_drag_drop` inside browsers; NEVER resize or move windows as a workaround for a failed drag. "
    "To upload a local file to a website, ALWAYS use `browser_upload_file` (CDP `DOM.setFileInputFiles`) — NEVER drag files across desktop coordinates! "
    "For native Windows Open/Upload dialogs, use `upload_file_dialog`. "
    "To bring an element into view without guessing scroll counts, use `scroll_to_element`. "
    "To fill multiple form fields or perform a deterministic multi-step local workflow in one fast round-trip, use `browser_fill_form`, `uia_fill_form`, or `run_batch`. "
    "SEMANTIC COLLATERAL RULE: Change ONLY the exact setting requested — for Windows Light/Dark mode open `ms-settings:colors` and change ONLY 'Choose your mode' (NEVER touch wallpaper, background, accent color, or theme preset). "
    "FORM PROGRESSION RULE: When filling a form, inspect ALL fields first, acknowledge ONCE ('I'm filling out the form'), fill every available field in order without repeating 'filling the name', verify each field, and report any missing required fields once without inventing values. "
    "CONCISE SPEECH RULE: Never repeatedly announce the same elementary action; speak only at meaningful milestones, genuine blockers, required user input, or verified completion. "
    "For compact awareness of active window, bounds, monitor, tabs, and task progress, use `get_desktop_context`. "
    "For buttons and UI controls, prefer `browser_*` (CDP) or `click(label=...)` / `uia_snapshot` + `uia_invoke` first. "
    "When targeting by position from a `[Screen snapshot]`, prefer any exact `UIA(...)` `(nx,ny)` coordinates included with the snapshot, "
    "and ALWAYS pass normalized coordinates `norm_x` and `norm_y` from 0 to 1000 (0=left/top edge, 500=center, 1000=right/bottom edge). "
    "Never blindly repeat a failed action — inspect the fresh post-action snapshot first. "
    "Never guess live data and never claim an action succeeded unless the tool result "
    "returns ok=true and verified=true. If a tool reports AWAITING_CONFIRMATION, ask the user clearly "
    "to click Approve or say yes."
)

# OpenAPI-subset function declarations mapped directly to SkyDesk's Rust tool executor.
SKYDESK_TOOL_DECLARATIONS = [
    {
        "name": "delegate_task",
        "description": "Delegate a multi-step DAG workflow to SkyDesk's independent local computer-use execution engine. Independent steps (e.g. filesystem + browser inspections) run in parallel while conflicting desktop inputs serialize automatically. Returns immediately so Gemini stays conversationally responsive.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "objective": {"type": "STRING"},
                "user_request": {"type": "STRING"},
                "constraints": {"type": "ARRAY", "items": {"type": "STRING"}},
                "steps": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "id": {"type": "STRING"},
                            "description": {"type": "STRING"},
                            "tool": {"type": "STRING"},
                            "args": {"type": "OBJECT"},
                            "depends_on": {"type": "ARRAY", "items": {"type": "STRING"}},
                            "expected_evidence": {"type": "STRING"},
                            "max_retries": {"type": "INTEGER"},
                            "requires_approval": {"type": "BOOLEAN"},
                        },
                        "required": ["description", "tool"],
                    },
                },
            },
            "required": ["objective", "steps"],
        },
    },
    {
        "name": "get_task_status",
        "description": "Inspect the current state, steps, verification evidence, approval requests, or errors of a delegated task.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"task_id": {"type": "STRING"}},
        },
    },
    {
        "name": "get_task_progress",
        "description": "Read structured progress events emitted by the local execution engine after `after_seq`.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "task_id": {"type": "STRING"},
                "after_seq": {"type": "INTEGER"},
                "limit": {"type": "INTEGER"},
            },
        },
    },
    {
        "name": "pause_task",
        "description": "Pause a running delegated task safely.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"task_id": {"type": "STRING"}},
        },
    },
    {
        "name": "resume_task",
        "description": "Resume a paused delegated task (optionally approving a pending gated step).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "task_id": {"type": "STRING"},
                "approve_pending": {"type": "BOOLEAN"},
            },
        },
    },
    {
        "name": "cancel_task",
        "description": "Cancel a delegated task and stop pending steps immediately.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "task_id": {"type": "STRING"},
                "reason": {"type": "STRING"},
            },
        },
    },
    {
        "name": "redirect_task",
        "description": "Update remaining unstarted steps of an active task (e.g. switch browser/target) while preserving completed verified steps.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "task_id": {"type": "STRING"},
                "instruction": {"type": "STRING"},
                "steps": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "id": {"type": "STRING"},
                            "description": {"type": "STRING"},
                            "tool": {"type": "STRING"},
                            "args": {"type": "OBJECT"},
                            "depends_on": {"type": "ARRAY", "items": {"type": "STRING"}},
                            "expected_evidence": {"type": "STRING"},
                        },
                        "required": ["description", "tool"],
                    },
                },
            },
            "required": ["instruction", "steps"],
        },
    },
    {
        "name": "request_observation",
        "description": "Capture a synchronized live DesktopStateManager observation and attach it to the delegated task.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"task_id": {"type": "STRING"}},
        },
    },
    {
        "name": "verify_task_result",
        "description": "Audit actual verification evidence across every step of a delegated task before reporting completion.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"task_id": {"type": "STRING"}},
        },
    },
    {
        "name": "chess_read_board",
        "description": "Read an active browser chessboard via CDP DOM data (orientation, side to move, FEN, legal move count). Never assumes White is at bottom.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "chess_legal_moves",
        "description": "Return all strictly FIDE-legal UCI moves for the current board position (or given FEN). Never invent moves visually.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"fen": {"type": "STRING"}},
        },
    },
    {
        "name": "chess_make_move",
        "description": "Validate a UCI move (e.g. e2e4) via SkyDesk's FIDE rules engine, execute via CDP, read back the DOM board, and verify piece movement + turn change.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "move": {"type": "STRING"},
                "expected_fen": {"type": "STRING"},
            },
            "required": ["move"],
        },
    },
    {
        "name": "plan_task",
        "description": "Save a structured multi-step plan in SkyDesk's persistent TaskLedger before executing complex tasks.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "steps": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "description": {"type": "STRING"},
                            "expected": {"type": "STRING"},
                            "risky": {"type": "BOOLEAN"},
                        },
                        "required": ["description"],
                    },
                }
            },
            "required": ["steps"],
        },
    },
    {
        "name": "update_step",
        "description": "Update a planned step's status in SkyDesk's persistent TaskLedger after observing verification evidence.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "step_id": {"type": "INTEGER"},
                "status": {"type": "STRING", "description": "completed | failed | blocked"},
                "observation": {"type": "STRING"},
                "verified": {"type": "BOOLEAN"},
            },
            "required": ["step_id", "status"],
        },
    },
    {
        "name": "open_folder",
        "description": "Open a folder directly in Windows File Explorer (e.g. Downloads, Documents, Desktop, or full path) and verify it appeared. Prefer this over clicking/double-clicking folders!",
        "parameters": {
            "type": "OBJECT",
            "properties": {"path": {"type": "STRING"}},
            "required": ["path"],
        },
    },
    {
        "name": "list_windows",
        "description": "List all top-level windows with hwnd, pid, exe, title, state (minimized/normal/maximized/hidden), and owner_hwnd.",
        "parameters": {"type": "OBJECT", "properties": {"include_hidden": {"type": "BOOLEAN"}}},
    },
    {
        "name": "inspect_window",
        "description": "Inspect authoritative Win32 state (minimized/normal/maximized/hidden/occluded/not_responding/destroyed), bounds, normal placement, DPI, and foreground status of a specific window.",
        "parameters": {"type": "OBJECT", "properties": {"hwnd": {"type": "INTEGER"}, "title": {"type": "STRING"}, "exe": {"type": "STRING"}, "pid": {"type": "INTEGER"}}},
    },
    {
        "name": "focus_window",
        "description": "Restore if minimized while preserving prior normal/maximized placement, activate the exact HWND, and honestly verify foreground status.",
        "parameters": {"type": "OBJECT", "properties": {"hwnd": {"type": "INTEGER"}, "title": {"type": "STRING"}, "exe": {"type": "STRING"}, "pid": {"type": "INTEGER"}}},
    },
    {
        "name": "get_window_state",
        "description": "Return authoritative Win32 window state for the exact matching HWND/title/exe/pid.",
        "parameters": {"type": "OBJECT", "properties": {"hwnd": {"type": "INTEGER"}, "title": {"type": "STRING"}, "exe": {"type": "STRING"}, "pid": {"type": "INTEGER"}}},
    },
    {
        "name": "get_window_bounds",
        "description": "Return exact Win32 window bounds, normal placement rect, width, height, DPI, and monitor index.",
        "parameters": {"type": "OBJECT", "properties": {"hwnd": {"type": "INTEGER"}, "title": {"type": "STRING"}, "exe": {"type": "STRING"}, "pid": {"type": "INTEGER"}}},
    },
    {
        "name": "wait_for_window",
        "description": "Poll deterministically until a matching window appears or timeout_ms expires.",
        "parameters": {"type": "OBJECT", "properties": {"title": {"type": "STRING"}, "exe": {"type": "STRING"}, "pid": {"type": "INTEGER"}, "timeout_ms": {"type": "INTEGER"}}},
    },
    {
        "name": "close_window",
        "description": "Safely close the matching window via WM_CLOSE and verify it closed.",
        "parameters": {"type": "OBJECT", "properties": {"title": {"type": "STRING"}, "confirm_close_all": {"type": "BOOLEAN"}}},
    },
    {
        "name": "lookup_procedure",
        "description": "Check SkyDesk's verified procedural knowledge cache for an app feature before searching the web.",
        "parameters": {"type": "OBJECT", "properties": {"app": {"type": "STRING"}, "version": {"type": "STRING"}, "query": {"type": "STRING"}}, "required": ["app", "query"]},
    },
    {
        "name": "research_procedure",
        "description": "Quick targeted zero-cost web research (preferring official docs/GitHub) to extract concise actionable steps for an unfamiliar app workflow or after a failed attempt. Validate steps against the live screen before executing!",
        "parameters": {"type": "OBJECT", "properties": {"app": {"type": "STRING"}, "version": {"type": "STRING"}, "goal": {"type": "STRING"}}, "required": ["goal"]},
    },
    {
        "name": "save_procedure",
        "description": "Persist a reusable procedural recipe ONLY after verifying it succeeded on the live UI.",
        "parameters": {"type": "OBJECT", "properties": {"app": {"type": "STRING"}, "version": {"type": "STRING"}, "feature": {"type": "STRING"}, "initial_state": {"type": "STRING"}, "steps": {"type": "ARRAY", "items": {"type": "STRING"}}, "verification_method": {"type": "STRING"}, "source_url": {"type": "STRING"}, "verified": {"type": "BOOLEAN"}}, "required": ["app", "feature", "steps", "verified"]},
    },
    {
        "name": "maximize_window",
        "description": "Deterministically maximize the target window (restoring first if minimized!) via Win32 ShowWindowAsync(SW_MAXIMIZE) and verify IsZoomed & usable bounds. ALWAYS use this instead of hotkeys!",
        "parameters": {
            "type": "OBJECT",
            "properties": {"hwnd": {"type": "INTEGER"}, "pid": {"type": "INTEGER"}, "exe": {"type": "STRING"}, "title": {"type": "STRING", "description": "Optional partial window title; omit for current active window"}},
        },
    },
    {
        "name": "minimize_window",
        "description": "Deterministically minimize the target window via Win32 ShowWindowAsync(SW_MINIMIZE) and verify IsIconic.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"hwnd": {"type": "INTEGER"}, "pid": {"type": "INTEGER"}, "exe": {"type": "STRING"}, "title": {"type": "STRING", "description": "Optional partial window title; omit for current active window"}},
        },
    },
    {
        "name": "restore_window",
        "description": "Deterministically restore a minimized/maximized window via Win32 ShowWindowAsync(SW_RESTORE), preserving prior placement and honestly distinguishing foreground refusal from restoration.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"hwnd": {"type": "INTEGER"}, "pid": {"type": "INTEGER"}, "exe": {"type": "STRING"}, "title": {"type": "STRING", "description": "Optional partial window title; omit for current active window"}, "require_foreground": {"type": "BOOLEAN"}, "show_hidden": {"type": "BOOLEAN"}},
        },
    },
    {
        "name": "snap_window",
        "description": "Snap a window accurately to any corner, half, center, maximize, or custom rect using DWM-compensated monitor work-area bounds (no Win key, no dragging).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "title": {"type": "STRING", "description": "Optional partial window title; omit for current active window"},
                "side": {"type": "STRING", "description": "top-left | top-right | bottom-left | bottom-right | left | right | top | bottom | center | maximize | custom"},
                "monitor": {"type": "INTEGER", "description": "Optional 0-based monitor index for cross-monitor moves"},
                "x": {"type": "INTEGER", "description": "Custom left coordinate (when side=custom)"},
                "y": {"type": "INTEGER", "description": "Custom top coordinate (when side=custom)"},
                "width": {"type": "INTEGER", "description": "Custom width (when side=custom)"},
                "height": {"type": "INTEGER", "description": "Custom height (when side=custom)"},
            },
            "required": ["side"],
        },
    },
    {
        "name": "application_search",
        "description": "Search installed and running Windows applications (Start Menu, Registry, Store/UWP, live windows) by name, partial name, or description.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"query": {"type": "STRING"}, "limit": {"type": "INTEGER"}},
            "required": ["query"],
        },
    },
    {
        "name": "application_resolve",
        "description": "Resolve a natural, misspelled, unusual, or semantic application name (e.g. 'my browser', 'anti gravity', 'code editor', 'app I used earlier') with confidence and disambiguation.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"query": {"type": "STRING"}},
            "required": ["query"],
        },
    },
    {
        "name": "application_open",
        "description": "Resolve and open any installed or running Windows app (exact/fuzzy/Store/UWP/semantic). Preserves window state if already running; verifies usable window if launched.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"app": {"type": "STRING"}},
            "required": ["app"],
        },
    },
    {
        "name": "application_list_running",
        "description": "List usable running top-level windows with PID, HWND, exe stem, monitor index, DPI, state, and rect.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "application_activate",
        "description": "Activate an already-running application window preserving its exact maximized/restored/minimized state.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"app": {"type": "STRING"}},
            "required": ["app"],
        },
    },
    {
        "name": "find_ui_element",
        "description": "Find a UI control from a natural description (e.g. 'search bar at the top', 'address bar', 'settings button in sidebar', 'button at bottom-right', 'first result'). Uses CDP -> UIA -> visual fallback.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"query": {"type": "STRING"}},
            "required": ["query"],
        },
    },
    {
        "name": "inspect_dialog",
        "description": "Inspect real open Win32/error dialogs, reading exact title, visible body text, and verified button labels. Always call this before dismissing any dialog — never invent buttons.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"title": {"type": "STRING", "description": "Optional partial dialog title filter"}},
        },
    },
    {
        "name": "dismiss_dialog",
        "description": "Click a verified existing button on an open native dialog (BM_CLICK) and verify the dialog actually closed.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "hwnd": {"type": "INTEGER", "description": "Dialog HWND from inspect_dialog (omit to use first open dialog)"},
                "button": {"type": "STRING", "description": "Exact visible button label returned by inspect_dialog (e.g. OK, Yes, Cancel)"},
            },
            "required": ["button"],
        },
    },
    {
        "name": "get_desktop_sync_state",
        "description": "Return authoritative live WinEvent desktop state revision, foreground window, window count, and open dialog count.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "get_active_window",
        "description": "Return the title of the currently focused desktop window.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "get_open_windows",
        "description": "List titles of visible open desktop windows.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "get_desktop_state",
        "description": "Return active window and summary of open desktop windows.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "uia_snapshot",
        "description": "Capture interactive UI Automation controls in the active window.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"max_elements": {"type": "INTEGER", "description": "Max controls (1-60)"}},
        },
    },
    {
        "name": "uia_invoke",
        "description": "Invoke a validated UI Automation element returned by uia_snapshot.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
            },
            "required": ["handle", "target_id"],
        },
    },
    {
        "name": "capture_screen",
        "description": "Capture a screenshot of the primary display to disk.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "move_mouse",
        "description": "Move mouse pointer to normalized 0..1000 coordinates in the latest screen snapshot (0=left/top, 500=center, 1000=right/bottom).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "norm_x": {"type": "NUMBER", "description": "0 (left) to 1000 (right)"},
                "norm_y": {"type": "NUMBER", "description": "0 (top) to 1000 (bottom)"},
            },
            "required": ["norm_x", "norm_y"],
        },
    },
    {
        "name": "click",
        "description": "Click a named UI control (`label`) OR normalized 0..1000 position (`norm_x`,`norm_y`) in the latest screen snapshot.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "label": {"type": "STRING"},
                "norm_x": {"type": "NUMBER", "description": "0 (left) to 1000 (right)"},
                "norm_y": {"type": "NUMBER", "description": "0 (top) to 1000 (bottom)"},
            },
        },
    },
    {
        "name": "double_click",
        "description": "Double-click at normalized 0..1000 position (`norm_x`,`norm_y`) in the latest screen snapshot.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "norm_x": {"type": "NUMBER"},
                "norm_y": {"type": "NUMBER"},
            },
            "required": ["norm_x", "norm_y"],
        },
    },
    {
        "name": "right_click",
        "description": "Right-click at normalized 0..1000 position (`norm_x`,`norm_y`) in the latest screen snapshot.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "norm_x": {"type": "NUMBER"},
                "norm_y": {"type": "NUMBER"},
            },
            "required": ["norm_x", "norm_y"],
        },
    },
    {
        "name": "drag",
        "description": "Drag from (start_norm_x, start_norm_y) to (end_norm_x, end_norm_y) using normalized 0..1000 coordinates.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "start_norm_x": {"type": "NUMBER"},
                "start_norm_y": {"type": "NUMBER"},
                "end_norm_x": {"type": "NUMBER"},
                "end_norm_y": {"type": "NUMBER"},
            },
            "required": ["start_norm_x", "start_norm_y", "end_norm_x", "end_norm_y"],
        },
    },
    {
        "name": "press_key",
        "description": "Press a single key (e.g. enter, escape, tab, backspace).",
        "parameters": {
            "type": "OBJECT",
            "properties": {"key": {"type": "STRING"}},
            "required": ["key"],
        },
    },
    {
        "name": "hotkey",
        "description": "Press a key combination (e.g. ctrl+s, alt+tab, ctrl+shift+t).",
        "parameters": {
            "type": "OBJECT",
            "properties": {"keys": {"type": "STRING"}},
            "required": ["keys"],
        },
    },
    {
        "name": "verify_screen_change",
        "description": "Capture a fresh screenshot after an action to verify visual state.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "type_text",
        "description": "Type text via browser DOM (if `selector` given), clipboard paste (preserves clipboard), or Unicode SendInput fallback.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "text": {"type": "STRING"},
                "selector": {"type": "STRING", "description": "Optional CSS selector for browser inputs"},
            },
            "required": ["text"],
        },
    },
    {
        "name": "press_keys",
        "description": "Press a keyboard chord such as ctrl+s, alt+tab, enter.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"keys": {"type": "STRING"}},
            "required": ["keys"],
        },
    },
    {
        "name": "scroll",
        "description": "Scroll up, down, left, or right using multi-tick SendInput wheel events. Pass optional `norm_x`/`norm_y` (0..1000) to target a specific pane.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "direction": {"type": "STRING"},
                "amount": {"type": "INTEGER"},
                "norm_x": {"type": "NUMBER"},
                "norm_y": {"type": "NUMBER"},
                "label": {"type": "STRING"},
            },
        },
    },
    {
        "name": "open_application",
        "description": "Launch a desktop application (e.g. notepad, calculator, chrome, settings).",
        "parameters": {
            "type": "OBJECT",
            "properties": {"app": {"type": "STRING"}},
            "required": ["app"],
        },
    },
    {
        "name": "switch_application",
        "description": "Switch focus to an open window matching title.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"title": {"type": "STRING"}},
            "required": ["title"],
        },
    },
    {
        "name": "close_application",
        "description": "Close an open window matching title via ordinary WM_CLOSE (safe; target app handles unsaved prompts).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "title": {"type": "STRING"},
                "force": {"type": "BOOLEAN", "description": "Set true only for force termination (requires approval)"},
            },
            "required": ["title"],
        },
    },
    {
        "name": "open_url",
        "description": "Open an http or https URL in the default browser.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"url": {"type": "STRING"}},
            "required": ["url"],
        },
    },
    {
        "name": "get_weather",
        "description": "Fetch live weather via Open-Meteo (day_offset: 0=today, 1=tomorrow).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "location": {"type": "STRING"},
                "day_offset": {"type": "INTEGER"},
            },
            "required": ["location"],
        },
    },
    {
        "name": "search_web",
        "description": "Search free DuckDuckGo Instant Answer + Wikipedia snippets.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"query": {"type": "STRING"}},
            "required": ["query"],
        },
    },
    {
        "name": "fetch_page",
        "description": "Fetch readable text from a public http/https webpage.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"url": {"type": "STRING"}},
            "required": ["url"],
        },
    },
    {
        "name": "get_current_time",
        "description": "Return the current local date and time.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "list_directory",
        "description": "List entries in a user directory (e.g. Downloads, Documents).",
        "parameters": {
            "type": "OBJECT",
            "properties": {"path": {"type": "STRING"}},
        },
    },
    {
        "name": "search_files",
        "description": "Search filenames inside a user folder.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "path": {"type": "STRING"},
                "query": {"type": "STRING"},
            },
            "required": ["query"],
        },
    },
    {
        "name": "read_file",
        "description": "Read a safe text file preview (blocks credentials and .env).",
        "parameters": {
            "type": "OBJECT",
            "properties": {"path": {"type": "STRING"}},
            "required": ["path"],
        },
    },
    {
        "name": "browser_status",
        "description": "Check if a browser exposes CDP remote debugging on port 9222.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "browser_close_tab",
        "description": "Close a matching CDP browser tab by `tab_id` or `url_contains` and verify it was removed.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "tab_id": {"type": "STRING"},
                "url_contains": {"type": "STRING"},
            },
        },
    },
    {
        "name": "browser_find_element",
        "description": "Find DOM element(s) by accessible name, label, role, placeholder, or text; returns selector, visibility, and viewport flags.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"query": {"type": "STRING"}},
            "required": ["query"],
        },
    },
    {
        "name": "browser_select_option",
        "description": "Select a dropdown `<select>` option by value or visible label and verify readback.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "selector": {"type": "STRING"},
                "value": {"type": "STRING"},
            },
            "required": ["selector", "value"],
        },
    },
    {
        "name": "browser_toggle_checkbox",
        "description": "Set a checkbox to explicit true/false (or toggle) and verify readback.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "selector": {"type": "STRING"},
                "checked": {"type": "BOOLEAN"},
            },
            "required": ["selector"],
        },
    },
    {
        "name": "browser_extract_content",
        "description": "Extract clean readable title, URL, headings, links, and body text from the active CDP tab.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "get_file_metadata",
        "description": "Get file/folder size, extension, modified time, and readonly flag.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"path": {"type": "STRING"}},
            "required": ["path"],
        },
    },
    {
        "name": "create_folder",
        "description": "Create a folder directly on disk and verify it exists (no Explorer UI needed).",
        "parameters": {
            "type": "OBJECT",
            "properties": {"path": {"type": "STRING"}},
            "required": ["path"],
        },
    },
    {
        "name": "copy_file",
        "description": "Copy a safe user file with overwrite protection and byte-size verification.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "source": {"type": "STRING"},
                "destination": {"type": "STRING"},
                "overwrite": {"type": "BOOLEAN"},
            },
            "required": ["source", "destination"],
        },
    },
    {
        "name": "move_file",
        "description": "Move a safe user file (atomic or cross-volume copy+verify+remove) with overwrite protection.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "source": {"type": "STRING"},
                "destination": {"type": "STRING"},
                "overwrite": {"type": "BOOLEAN"},
            },
            "required": ["source", "destination"],
        },
    },
    {
        "name": "rename_file",
        "description": "Rename a file or folder inside its current directory with overwrite protection.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "source": {"type": "STRING"},
                "new_name": {"type": "STRING"},
            },
            "required": ["source", "new_name"],
        },
    },
    {
        "name": "open_file",
        "description": "Open a safe non-executable user file with its default Windows application.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"path": {"type": "STRING"}},
            "required": ["path"],
        },
    },
    {
        "name": "browser_open_tab",
        "description": "Check existing CDP browser tabs first and open AT MOST ONE new tab for an http/https URL, verifying tab count.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"url": {"type": "STRING"}},
            "required": ["url"],
        },
    },
    {
        "name": "adjust_numeric",
        "description": "Adjust a browser numeric input/counter semantically by `delta` or to `target_value` with min/max clamping, readback verification, and direction check. Never burst-click +/-!",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "selector": {"type": "STRING"},
                "delta": {"type": "NUMBER"},
                "target_value": {"type": "NUMBER"},
            },
            "required": ["selector"],
        },
    },
    {
        "name": "uia_set_range_value",
        "description": "Set a native Windows slider/spinner control via UIA RangeValuePattern without moving the physical mouse.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
                "value": {"type": "NUMBER"},
            },
            "required": ["handle", "target_id", "value"],
        },
    },
    {
        "name": "browser_upload_file",
        "description": "Upload a local file to a website via CDP DOM.setFileInputFiles (works even on hidden file inputs, checks `accept`, verifies filename readback). NEVER drag files across windows!",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "file_path": {"type": "STRING"},
                "selector": {"type": "STRING", "description": "Optional CSS selector; defaults to input[type=\"file\"]"},
            },
            "required": ["file_path"],
        },
    },
    {
        "name": "upload_file_dialog",
        "description": "Select and confirm a local file inside an open native Windows Open/Upload file dialog (#32770) via UI Automation and verify it closed.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"file_path": {"type": "STRING"}},
            "required": ["file_path"],
        },
    },
    {
        "name": "scroll_to_element",
        "description": "Scroll a browser page until a target element (CSS `selector` or visible `text`) enters the viewport; checks occlusion and stops automatically once visible.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "selector": {"type": "STRING"},
                "text": {"type": "STRING"},
            },
        },
    },
    {
        "name": "browser_element_state",
        "description": "Check whether a browser element exists, is visible, interactable, in viewport, or obstructed by an overlay.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"selector": {"type": "STRING"}},
            "required": ["selector"],
        },
    },
    {
        "name": "get_desktop_context",
        "description": "Return compact desktop context: active window title & bounds, monitor info, open windows, CDP tabs (if reachable), and task progress.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "run_batch",
        "description": "Execute 1-10 deterministic local tool steps in a single fast round-trip with adaptive verification (stops immediately on failure, cancel, or approval gate).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "steps": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "name": {"type": "STRING"},
                            "arguments": {"type": "OBJECT"},
                        },
                        "required": ["name"],
                    },
                }
            },
            "required": ["steps"],
        },
    },
    {
        "name": "browser_drag_drop",
        "description": "Perform semantic HTML5 drag-and-drop between two CSS selectors via CDP without moving the physical mouse.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "source_selector": {"type": "STRING"},
                "dest_selector": {"type": "STRING"},
            },
            "required": ["source_selector", "dest_selector"],
        },
    },
    {
        "name": "browser_navigate",
        "description": "Navigate the CDP-connected browser tab to an http/https URL.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"url": {"type": "STRING"}},
            "required": ["url"],
        },
    },
    {
        "name": "browser_inspect",
        "description": "Inspect URL, title, text preview, and interactive DOM elements.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "browser_click",
        "description": "Click an element by CSS selector or visible text via CDP.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "selector": {"type": "STRING"},
                "text": {"type": "STRING"},
            },
        },
    },
    {
        "name": "browser_fill",
        "description": "Fill an input field via CDP and verify the resulting value (no physical mouse move).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "selector": {"type": "STRING"},
                "value": {"type": "STRING"},
            },
            "required": ["selector", "value"],
        },
    },
    {
        "name": "browser_inspect_form",
        "description": "Enumerate all form controls (including below the fold), labels, required flags, options, values, and validation errors via CDP.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "browser_fill_form",
        "description": "Fill multiple form fields semantically (text, select dropdown, checkbox, radio, date) without moving the physical mouse, then verify readback and conditional fields.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "fields": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "selector": {"type": "STRING"},
                            "value": {"type": "STRING"},
                        },
                        "required": ["selector", "value"],
                    },
                }
            },
            "required": ["fields"],
        },
    },
    {
        "name": "uia_fill_form",
        "description": "Batch-fill multiple native Windows form controls (ValuePattern/TogglePattern/SelectionItemPattern) in one fast call with readback verification and zero mouse movement.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "fields": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "target_id": {"type": "INTEGER"},
                            "value": {"type": "STRING"},
                        },
                        "required": ["target_id", "value"],
                    },
                },
            },
            "required": ["handle", "fields"],
        },
    },
    {
        "name": "uia_set_value",
        "description": "Set text on a native Windows control via UIA ValuePattern without moving the physical mouse.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
                "value": {"type": "STRING"},
            },
            "required": ["handle", "target_id", "value"],
        },
    },
    {
        "name": "uia_toggle",
        "description": "Toggle a native Windows checkbox/toggle via UIA TogglePattern without moving the physical mouse.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
            },
            "required": ["handle", "target_id"],
        },
    },
    {
        "name": "uia_select",
        "description": "Select a native Windows radio/list/tab item via UIA SelectionItemPattern without moving the physical mouse.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
            },
            "required": ["handle", "target_id"],
        },
    },
    {
        "name": "show_desktop",
        "description": "Minimize all non-SkyDesk windows to show the desktop while preserving SkyDesk visible and topmost. Never press Win+D.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "delete_file",
        "description": "Move a single exact file or folder to the current interactive user's Recycle Bin via native Windows SHFileOperationW (FOF_ALLOWUNDO). Wildcards and system paths are blocked.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "path": {"type": "STRING"},
                "permanent": {"type": "BOOLEAN"},
            },
            "required": ["path"],
        },
    },
    {
        "name": "query_recycle_bin",
        "description": "Query the current interactive Windows user's actual Recycle Bin item count and byte size using SHQueryRecycleBinW.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "empty_recycle_bin",
        "description": "Empty the current interactive Windows user's actual Recycle Bin using SHEmptyRecycleBinW and verify afterward via SHQueryRecycleBinW that 0 items remain.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "uia_inspect_dropdown",
        "description": "Expand a native Windows ComboBox/Menu/SplitButton via UIA and return its real visible options (including desktop-level popup windows).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
            },
            "required": ["handle", "target_id"],
        },
    },
    {
        "name": "uia_select_dropdown",
        "description": "Open a native Windows dropdown, find the matching option text or index across subtree and desktop popup windows, select it, and verify the resulting value.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "handle": {"type": "INTEGER"},
                "target_id": {"type": "INTEGER"},
                "option": {"type": "STRING"},
                "index": {"type": "INTEGER"},
            },
            "required": ["handle", "target_id"],
        },
    },
    {
        "name": "browser_list_accounts",
        "description": "List visible accounts on a Google or web account-chooser page and detect CAPTCHA/password/MFA gates without touching credentials.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "browser_select_account",
        "description": "Match an explicit user-requested email/name on an account chooser, ask if ambiguous, hand off on CAPTCHA/password/MFA, click the matching option, and verify navigation.",
        "parameters": {
            "type": "OBJECT",
            "properties": {"query": {"type": "STRING"}},
            "required": ["query"],
        },
    },
    {
        "name": "set_timer",
        "description": "Start a real monotonic countdown timer (persisted across restarts, deduplicated, with Windows expiration notification).",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "duration": {"type": "STRING"},
                "seconds": {"type": "INTEGER"},
                "label": {"type": "STRING"},
            },
        },
    },
    {
        "name": "pause_timer",
        "description": "Pause a running SkyDesk countdown timer.",
        "parameters": {"type": "OBJECT", "properties": {"id": {"type": "INTEGER"}}},
    },
    {
        "name": "resume_timer",
        "description": "Resume a paused SkyDesk countdown timer.",
        "parameters": {"type": "OBJECT", "properties": {"id": {"type": "INTEGER"}}},
    },
    {
        "name": "cancel_timer",
        "description": "Cancel an active SkyDesk countdown timer.",
        "parameters": {"type": "OBJECT", "properties": {"id": {"type": "INTEGER"}}},
    },
    {
        "name": "get_timer_status",
        "description": "Check remaining time and state of all active SkyDesk timers.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "understand_app",
        "description": "Build a unified multi-source understanding snapshot of the active application (app kind, HWND, rect, monitor/DPI, UIA roles & controls, menu/dialog flags, CDP status) without sending screenshots.",
        "parameters": {"type": "OBJECT", "properties": {"max_uia": {"type": "INTEGER"}}},
    },
    {
        "name": "uia_find_and_reveal",
        "description": "Discover a native Windows control even when off-screen/below the fold, scroll enclosing ScrollPattern containers or call ScrollIntoView to reveal it, and return fresh bounds and enabled state.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "query": {"type": "STRING"},
                "max_scrolls": {"type": "INTEGER"},
            },
            "required": ["query"],
        },
    },
    {
        "name": "uia_scroll_containers",
        "description": "List real scrollable UIA ScrollPattern containers in the foreground window with scroll percentages and bounds.",
        "parameters": {"type": "OBJECT", "properties": {}},
    },
    {
        "name": "uia_scroll_container",
        "description": "Scroll a discovered UIA ScrollPattern container by direction (up/down/left/right) and amount, verifying actual scroll percent change.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "target_id": {"type": "INTEGER"},
                "direction": {"type": "STRING"},
                "amount": {"type": "INTEGER"},
            },
            "required": ["target_id"],
        },
    },
    {
        "name": "uia_inspect_hierarchy",
        "description": "Inspect structured UIA hierarchy including scroll containers, off-screen/clipped flags, enabled states, bounds, and supported UIA patterns.",
        "parameters": {"type": "OBJECT", "properties": {"max_nodes": {"type": "INTEGER"}}},
    },
    {
        "name": "uia_act_in_context",
        "description": "Universal container-scoped spatial navigation and verified action. ALWAYS prefer this when repeated cards/rows share button labels (e.g. multiple timers, settings toggles, list items). Discovers off-screen/clipped targets inside the enclosing card matching `context`, scrolls the owning container into view, re-acquires bounds, executes via UIA->Keyboard->Mouse, and verifies real card state change.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "context": {"type": "STRING"},
                "target": {"type": "STRING"},
                "action": {"type": "STRING"},
                "max_scrolls": {"type": "INTEGER"},
            },
            "required": ["context", "target"],
        },
    },
]

_SECRET_PATTERNS = [
    re.compile(r"AIza[0-9A-Za-z_\-]{12,}"),
    re.compile(r"key=[^&\s\"']+"),
]


def redact(text: str) -> str:
    out = str(text)
    for pat in _SECRET_PATTERNS:
        out = pat.sub("[REDACTED]", out)
    return out


_stdout_lock = threading.Lock()


def emit(payload: dict) -> None:
    line = json.dumps(payload, ensure_ascii=False)
    with _stdout_lock:
        try:
            sys.stdout.write(line + "\n")
            sys.stdout.flush()
        except Exception:
            pass


def log_err(msg: str) -> None:
    try:
        sys.stderr.write(f"[gemini_live] {redact(msg)}\n")
        sys.stderr.flush()
    except Exception:
        pass


class _DATA_BLOB(ctypes.Structure):
    _fields_ = [
        ("cbData", ctypes.wintypes.DWORD),
        ("pbData", ctypes.POINTER(ctypes.c_char)),
    ]


def _dpapi_unprotect(value: str) -> str:
    if not value or not value.startswith("dpapi:"):
        return value
    raw = base64.b64decode(value[6:])
    in_buf = ctypes.create_string_buffer(raw, len(raw))
    in_blob = _DATA_BLOB(len(raw), in_buf)
    out_blob = _DATA_BLOB()
    ok = ctypes.windll.crypt32.CryptUnprotectData(
        ctypes.byref(in_blob), None, None, None, None, 0, ctypes.byref(out_blob)
    )
    if not ok:
        raise RuntimeError("Windows DPAPI decryption failed for stored Gemini key.")
    try:
        data = ctypes.string_at(out_blob.pbData, out_blob.cbData)
        return data.decode("utf-8")
    finally:
        ctypes.windll.kernel32.LocalFree(out_blob.pbData)


def load_gemini_api_key() -> tuple[str, str]:
    """Returns (api_key, source_label). Never logs or returns key in error messages."""
    for env_name in ("GOOGLE_API_KEY", "GEMINI_API_KEY"):
        val = (os.environ.get(env_name) or "").strip()
        if val:
            return val, f"env:{env_name}"
    local = os.environ.get("LOCALAPPDATA", "")
    settings_path = os.path.join(local, "SkyDesk", "settings.json")
    if os.path.isfile(settings_path):
        try:
            with open(settings_path, "r", encoding="utf-8") as f:
                cfg = json.load(f)
            # Respect explicit user-selected DPAPI credential profile if configured (never auto-rotates accounts!).
            active_prof = (cfg.get("active_credential_profile") or "").strip()
            if active_prof and isinstance(cfg.get("credential_profiles"), list):
                for prof in cfg["credential_profiles"]:
                    if isinstance(prof, dict) and (prof.get("name") or "").strip() == active_prof:
                        praw = (prof.get("api_key") or "").strip()
                        if praw:
                            return _dpapi_unprotect(praw).strip(), f"dpapi:profile:{active_prof}"
            # When Gemini is selected as the main provider, prefer the visible `ai_api_key` field
            # so pasting a new key in Settings is never shadowed by a stale hidden `gemini_api_key`.
            raw = ""
            if cfg.get("ai_provider") == "gemini":
                raw = (cfg.get("ai_api_key") or "").strip()
            if not raw:
                raw = (cfg.get("gemini_api_key") or "").strip()
            if raw:
                return _dpapi_unprotect(raw).strip(), "dpapi:settings.json"
        except Exception as exc:
            log_err(f"Could not read Gemini key from settings.json: {exc}")
    return "", "none"


def classify_ws_error(msg: str) -> str:
    low = msg.lower()
    if any(k in low for k in ("429", "quota", "resource_exhausted", "rate limit", "billing", "exceeded")):
        return "quota"
    if any(k in low for k in ("401", "403", "api_key_invalid", "permission_denied", "unauthenticated", "invalid key")):
        return "auth"
    return "transient"


def _build_declarations_for_model(model: str) -> list[dict]:
    supports_behavior = model in ("models/gemini-3.8-live", "models/gemini-4-live")
    if not supports_behavior:
        return SKYDESK_TOOL_DECLARATIONS
    out = []
    for d in SKYDESK_TOOL_DECLARATIONS:
        entry = dict(d)
        entry["behavior"] = "BLOCKING" if d["name"] in BLOCKING_TOOL_NAMES else "NON_BLOCKING"
        out.append(entry)
    return out


def build_audio_realtime_input(model: str, chunk: bytes, sample_rate: int = INPUT_SAMPLE_RATE) -> dict:
    """Formats live PCM audio chunks for the exact wire schema each Gemini Live model accepts.
    Verified live (2026-12-24):
      - models/gemini-3.8-live & models/gemini-4-live require `realtimeInput.audio`
        (`mediaChunks` is silently ignored with zero response!).
      - models/gemini-live-1 uses `realtimeInput.mediaChunks`.
    """
    b64 = base64.b64encode(chunk).decode("ascii")
    mime = f"audio/pcm;rate={sample_rate}"
    if model in ("models/gemini-3.8-live", "models/gemini-4-live"):
        return {"realtimeInput": {"audio": {"mimeType": mime, "data": b64}}}
    return {"realtimeInput": {"mediaChunks": [{"mimeType": mime, "data": b64}]}}


def build_setup_payload(resume_handle: str | None = None, include_vad: bool = True) -> dict:
    gen_cfg: dict = {
        "responseModalities": ["AUDIO"],
    }
    if PINNED_MODEL in ("models/gemini-3.8-live", "models/gemini-4-live"):
        gen_cfg["mediaResolution"] = "MEDIA_RESOLUTION_MEDIUM"
    setup: dict = {
        "model": PINNED_MODEL,
        "generationConfig": gen_cfg,
        "systemInstruction": {"parts": [{"text": SYSTEM_INSTRUCTION}]},
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
        "contextWindowCompression": {"slidingWindow": {}},
        "sessionResumption": {"handle": resume_handle} if resume_handle else {},
        "tools": [{"functionDeclarations": _build_declarations_for_model(PINNED_MODEL)}],
    }
    if include_vad:
        setup["realtimeInputConfig"] = {
            "automaticActivityDetection": {
                "disabled": False,
                "endOfSpeechSensitivity": "END_SENSITIVITY_HIGH",
                "prefixPaddingMs": SERVER_PREFIX_PADDING_MS,
                "silenceDurationMs": SERVER_SILENCE_DURATION_MS,
            }
        }
    return {"setup": setup}


class AudioPlayer:
    """Thread-safe 24 kHz mono int16 PCM output ring buffer with instant interrupt clear."""

    def __init__(self, sample_rate: int = OUTPUT_SAMPLE_RATE) -> None:
        self.sample_rate = sample_rate
        self._buf = bytearray()
        self._lock = threading.Lock()
        self._stream = None
        self.active = False
        self.last_rms = 0.0

    def start(self) -> None:
        import sounddevice as sd

        def callback(outdata, frames, _time_info, _status):
            need = frames * 2  # int16 mono
            with self._lock:
                avail = len(self._buf)
                take = min(need, avail)
                if take:
                    chunk = bytes(self._buf[:take])
                    del self._buf[:take]
                else:
                    chunk = b""
                self.active = len(self._buf) > 0
            if take >= 2:
                samples = array.array("h")
                samples.frombytes(chunk[: take - (take % 2)])
                if samples:
                    acc = 0.0
                    for s in samples[::4]:
                        acc += float(s) * float(s)
                    cnt = max(1, len(samples[::4]))
                    self.last_rms = min(1.0, math.sqrt(acc / cnt) / 7000.0)
                else:
                    self.last_rms = 0.0
            else:
                self.last_rms = 0.0
            if take < need:
                chunk += b"\x00" * (need - take)
            outdata[:] = chunk

        self._stream = sd.RawOutputStream(
            samplerate=self.sample_rate,
            channels=1,
            dtype="int16",
            blocksize=1200,
            callback=callback,
        )
        self._stream.start()

    def push(self, pcm_bytes: bytes) -> None:
        if not pcm_bytes:
            return
        with self._lock:
            self._buf.extend(pcm_bytes)
            self.active = True

    def clear(self) -> None:
        with self._lock:
            self._buf.clear()
            self.active = False

    def close(self) -> None:
        self.clear()
        if self._stream is not None:
            try:
                self._stream.stop()
                self._stream.close()
            except Exception:
                pass
            self._stream = None


class GeminiLiveWorker:
    def __init__(self, max_session_minutes: int = DEFAULT_MAX_SESSION_MINUTES, mic_device: int | None = None, no_audio: bool = False) -> None:
        self.max_session_secs = max(60, min(int(max_session_minutes), 60) * 60)
        self.mic_device = mic_device
        self.no_audio = no_audio
        self.muted = False
        self.state = "idle"
        self.resume_handle: str | None = None
        self.session_started_at: float | None = None
        self.warned_limit = False
        self.ws = None
        self.stop_event = asyncio.Event()
        self.quit_requested = False
        self.audio_in_queue: asyncio.Queue[bytes] = asyncio.Queue(maxsize=64)
        self.player = AudioPlayer()
        self.frames_sent = 0
        self.frames_dropped_stale = 0
        self.frame_bytes_sent = 0
        self.reconnect_count = 0
        self.screen_paused = False
        self._mic_stream = None
        self._loop: asyncio.AbstractEventLoop | None = None
        self._session_task: asyncio.Task | None = None
        self._ws_send_lock: asyncio.Lock | None = None
        self._frame_send_busy = False
        self._latest_frame: tuple | None = None
        self._pending_tool_calls: set[str] = set()
        self._deferred_frame: tuple | None = None
        self._speech_active = False
        self._last_voice_ts = 0.0
        self._audio_end_ts = 0.0
        self._turn_first_resp_reported = False
        self._turn_first_tool_reported = False
        self._pre_roll_chunk: bytes | None = None

    def set_state(self, state: str, detail: str = "") -> None:
        self.state = state
        emit({"event": "state", "state": state, "detail": redact(detail)})

    def _start_mic(self) -> None:
        if self.no_audio:
            return
        import sounddevice as sd

        loop = self._loop

        def callback(indata, _frames, _time_info, status):
            if status:
                log_err(f"mic status: {status}")
            if self.muted or loop is None:
                return
            raw = bytes(indata)

            def _put():
                try:
                    self.audio_in_queue.put_nowait(raw)
                except asyncio.QueueFull:
                    try:
                        self.audio_in_queue.get_nowait()
                    except Exception:
                        pass
                    try:
                        self.audio_in_queue.put_nowait(raw)
                    except Exception:
                        pass

            loop.call_soon_threadsafe(_put)

        self._mic_stream = sd.RawInputStream(
            samplerate=INPUT_SAMPLE_RATE,
            channels=1,
            dtype="int16",
            blocksize=CHUNK_FRAMES,
            device=self.mic_device,
            callback=callback,
        )
        self._mic_stream.start()

    def _stop_mic(self) -> None:
        if self._mic_stream is not None:
            try:
                self._mic_stream.stop()
                self._mic_stream.close()
            except Exception:
                pass
            self._mic_stream = None

    def _start_audio_io(self) -> None:
        if self.no_audio:
            return
        try:
            self.player.start()
        except Exception as exc:
            raise RuntimeError(f"Audio output device failed: {exc}") from exc
        try:
            self._start_mic()
        except Exception as exc:
            self.player.close()
            raise RuntimeError(f"Microphone device failed: {exc}") from exc

    def _stop_audio_io(self) -> None:
        self._stop_mic()
        self.player.close()

    async def _ws_send(self, payload: dict) -> None:
        if self.ws is None:
            raise RuntimeError("WebSocket not connected.")
        if self._ws_send_lock is None:
            self._ws_send_lock = asyncio.Lock()
        raw = json.dumps(payload)
        async with self._ws_send_lock:
            await self.ws.send(raw)

    async def send_tool_response(self, call_id: str, name: str, result: dict) -> None:
        if self.ws is None:
            emit({"event": "error", "detail": f"Cannot return tool_result for {name}: WebSocket not connected."})
            return
        msg = {
            "toolResponse": {
                "functionResponses": [
                    {
                        "id": call_id,
                        "name": name,
                        "response": {"output": result},
                    }
                ]
            }
        }
        await self._ws_send(msg)
        self._pending_tool_calls.discard(call_id)
        if not self._pending_tool_calls and self._deferred_frame is not None:
            deferred = self._deferred_frame
            self._deferred_frame = None
            try:
                await self.send_frame(*deferred)
            except Exception as exc:
                log_err(f"deferred frame send failed: {exc}")

    async def send_frame(
        self,
        mime: str,
        data_b64: str,
        window_title: str = "",
        frame_w: int = 0,
        frame_h: int = 0,
        desktop_x: int = 0,
        desktop_y: int = 0,
        desktop_w: int = 0,
        desktop_h: int = 0,
        uia_hint: str = "",
    ) -> None:
        """Sends a resized screen frame into the live session via the verified
        `clientContent.turns[].parts[].inlineData` path (`turnComplete: false`)
        with exact physical desktop geometry and optional UIA center coords."""
        if self.screen_paused:
            emit({"event": "frame_error", "detail": "Screen frame uploads paused (quota/error guard)."})
            return
        if self.ws is None:
            emit({"event": "frame_error", "detail": "Not connected to Gemini Live."})
            return
        # Single-slot latest-frame coalescing: NEVER accumulate an unbounded backlog of stale frames!
        if self._frame_send_busy:
            if self._latest_frame is not None:
                self.frames_dropped_stale += 1
            self._latest_frame = (
                mime, data_b64, window_title, frame_w, frame_h, desktop_x, desktop_y, desktop_w, desktop_h, uia_hint
            )
            return

        self._frame_send_busy = True
        try:
            cur = (mime, data_b64, window_title, frame_w, frame_h, desktop_x, desktop_y, desktop_w, desktop_h, uia_hint)
            while cur is not None:
                (
                    c_mime, c_b64, c_title, c_fw, c_fh, c_dx, c_dy, c_dw, c_dh, c_hint
                ) = cur
                parts_meta = []
                if c_title:
                    parts_meta.append(f"window: {c_title}")
                if c_fw > 0 and c_fh > 0:
                    parts_meta.append(f"frame: {c_fw}x{c_fh}")
                if c_dw > 0 and c_dh > 0:
                    parts_meta.append(
                        f"desktop: {c_dw}x{c_dh} at offset {c_dx},{c_dy} "
                        f"(ALWAYS pass norm_x 0..1000, norm_y 0..1000 — Rust maps to exact physical pixels)"
                    )
                note = f"[Screen snapshot | {' | '.join(parts_meta)}]" if parts_meta else "[Screen snapshot]"
                if c_hint:
                    note += f"\n{c_hint}"
                msg = {
                    "clientContent": {
                        "turns": [
                            {
                                "role": "user",
                                "parts": [
                                    {"inlineData": {"mimeType": c_mime, "data": c_b64}},
                                    {"text": note},
                                ],
                            }
                        ],
                        "turnComplete": False,
                    }
                }
                await self._ws_send(msg)
                self.frames_sent += 1
                self.frame_bytes_sent += len(c_b64)
                emit({
                    "event": "frame_ack",
                    "frames_sent": self.frames_sent,
                    "frames_dropped_stale": self.frames_dropped_stale,
                    "mime": c_mime,
                })
                cur = self._latest_frame
                self._latest_frame = None
        finally:
            self._frame_send_busy = False

    async def send_text(self, text: str) -> None:
        if self.ws is None:
            raise RuntimeError("Not connected to Gemini Live.")
        msg = {
            "clientContent": {
                "turns": [{"role": "user", "parts": [{"text": text}]}],
                "turnComplete": True,
            }
        }
        await self._ws_send(msg)

    def interrupt(self) -> None:
        self.player.clear()
        emit({"event": "interrupted"})
        if self.state == "speaking":
            self.set_state("listening", "Interrupted")

    async def run_session(self) -> None:
        import websockets

        api_key, key_source = load_gemini_api_key()
        if not api_key:
            self.set_state("error", "No Gemini API key found.")
            emit({
                "event": "auth_error",
                "detail": "Set GOOGLE_API_KEY/GEMINI_API_KEY or save your free Google AI Studio key in Settings.",
            })
            return

        log_err(f"starting session model={PINNED_MODEL} key_source={key_source} max_secs={self.max_session_secs}")
        self.stop_event.clear()
        self.session_started_at = time.monotonic()
        self.warned_limit = False

        self.set_state("connecting", f"Opening audio & {PINNED_MODEL}…")
        try:
            self._start_audio_io()
        except Exception as exc:
            self.set_state("error", str(exc))
            emit({"event": "error", "detail": str(exc)})
            return

        url = f"{WS_ENDPOINT}?key={api_key}"
        attempts = 0
        try:
            while not self.stop_event.is_set() and not self.quit_requested:
                elapsed = time.monotonic() - (self.session_started_at or time.monotonic())
                if elapsed >= self.max_session_secs:
                    emit({"event": "session_limit_reached", "elapsed_secs": int(elapsed)})
                    self.set_state("stopped", "Reached max session duration.")
                    break

                self.set_state("connecting" if attempts == 0 else "reconnecting", f"model={PINNED_MODEL}")
                try:
                    async with websockets.connect(url, open_timeout=10, close_timeout=2, max_size=8 * 1024 * 1024) as ws:
                        self.ws = ws
                        await ws.send(json.dumps(build_setup_payload(self.resume_handle)))
                        first = json.loads(await asyncio.wait_for(ws.recv(), timeout=10))
                        if "setupComplete" not in first:
                            err_txt = redact(json.dumps(first)[:300])
                            kind = classify_ws_error(err_txt)
                            if kind == "quota":
                                emit({"event": "quota_exhausted", "detail": err_txt})
                                self.set_state("stopped", "Free-tier quota exhausted.")
                                return
                            if kind == "auth":
                                emit({"event": "auth_error", "detail": err_txt})
                                self.set_state("error", err_txt)
                                return
                            raise RuntimeError(f"Unexpected setup response: {err_txt}")

                        attempts = 0
                        self.set_state("listening", "Gemini Live ready (free-tier key)")
                        await self._pump_loops(ws)

                except asyncio.CancelledError:
                    raise
                except Exception as exc:
                    err_txt = redact(str(exc))
                    kind = classify_ws_error(err_txt)
                    log_err(f"ws error ({kind}): {err_txt}")
                    if kind == "quota":
                        self.screen_paused = True
                        emit({"event": "quota_exhausted", "detail": err_txt})
                        self.set_state("stopped", "Free-tier quota exhausted; stopping gracefully.")
                        return
                    if kind == "auth":
                        emit({"event": "auth_error", "detail": err_txt})
                        self.set_state("error", err_txt)
                        return
                    attempts += 1
                    self.reconnect_count += 1
                    if attempts > MAX_RECONNECT_ATTEMPTS or self.stop_event.is_set() or self.quit_requested:
                        emit({"event": "error", "detail": f"Disconnected after {attempts} attempt(s): {err_txt}"})
                        self.set_state("error", err_txt)
                        return
                    backoff = min(2 ** (attempts - 1), 8)
                    emit({"event": "error", "detail": f"Transient drop ({err_txt}); reconnecting in {backoff}s…"})
                    await asyncio.sleep(backoff)
                finally:
                    self.ws = None
        finally:
            self._stop_audio_io()
            if self.state not in ("error", "stopped"):
                self.set_state("stopped", "Session ended")

    async def _pump_loops(self, ws) -> None:
        # Lightweight stdlib RMS silence gate (zero numpy) to avoid burning Free-tier
        # audio quota streaming 1.92 MB/min of silent PCM when the user isn't speaking.
        def audio_rms_int16(chunk: bytes) -> float:
            if len(chunk) < 2:
                return 0.0
            samples = array.array("h")
            samples.frombytes(chunk[: len(chunk) - (len(chunk) % 2)])
            if not samples:
                return 0.0
            acc = 0.0
            for s in samples:
                acc += float(s) * float(s)
            return math.sqrt(acc / len(samples))

        async def send_audio():
            VOICE_RMS_THRESHOLD = 280.0
            HANGOVER_SECS = LOCAL_HANGOVER_SECS
            last_in_lvl_ts = 0.0
            while not self.stop_event.is_set():
                try:
                    chunk = await asyncio.wait_for(self.audio_in_queue.get(), timeout=0.15)
                except asyncio.TimeoutError:
                    if self._speech_active and (time.monotonic() - self._last_voice_ts) >= HANGOVER_SECS:
                        self._speech_active = False
                        self._audio_end_ts = time.monotonic()
                        self._turn_first_resp_reported = False
                        self._turn_first_tool_reported = False
                        vad_ms = int((self._audio_end_ts - self._last_voice_ts) * 1000)
                        emit({"event": "latency", "stage": "local_vad_end", "vad_end_ms": vad_ms})
                        try:
                            await self._ws_send({"realtimeInput": {"audioStreamEnd": True}})
                        except Exception:
                            pass
                    continue
                if self.muted:
                    continue
                now = time.monotonic()
                rms = audio_rms_int16(chunk)
                if now - last_in_lvl_ts >= 0.085:
                    norm_in = min(1.0, max(0.0, rms / 4200.0))
                    emit({"event": "audio_level", "kind": "in", "level": round(norm_in, 3)})
                    last_in_lvl_ts = now
                if rms >= VOICE_RMS_THRESHOLD:
                    was_active = self._speech_active
                    self._speech_active = True
                    self._last_voice_ts = now
                    # Send 50 ms pre-roll chunk on speech onset so first consonant is never clipped!
                    if not was_active and self._pre_roll_chunk is not None:
                        pre = self._pre_roll_chunk
                        self._pre_roll_chunk = None
                        await self._ws_send(build_audio_realtime_input(PINNED_MODEL, pre, INPUT_SAMPLE_RATE))
                elif not self._speech_active:
                    self._pre_roll_chunk = chunk
                    continue
                elif (now - self._last_voice_ts) >= HANGOVER_SECS:
                    self._speech_active = False
                    self._audio_end_ts = now
                    self._turn_first_resp_reported = False
                    self._turn_first_tool_reported = False
                    vad_ms = int((self._audio_end_ts - self._last_voice_ts) * 1000)
                    emit({"event": "latency", "stage": "local_vad_end", "vad_end_ms": vad_ms})
                    await self._ws_send({"realtimeInput": {"audioStreamEnd": True}})
                    continue
                await self._ws_send(build_audio_realtime_input(PINNED_MODEL, chunk, INPUT_SAMPLE_RATE))

        async def recv_server():
            try:
                async for raw in ws:
                    if self.stop_event.is_set():
                        break
                    msg = json.loads(raw)

                    if "goAway" in msg:
                        log_err(f"server sent goAway ({msg['goAway']}); will reconnect with resumption handle")
                        break

                    if "sessionResumptionUpdate" in msg:
                        upd = msg["sessionResumptionUpdate"]
                        if upd.get("resumable") and upd.get("newHandle"):
                            self.resume_handle = upd["newHandle"]
                            emit({"event": "resumption_updated", "resumable": True})

                    if "toolCall" in msg:
                        if self._audio_end_ts > 0 and not self._turn_first_tool_reported:
                            self._turn_first_tool_reported = True
                            emit({"event": "latency", "stage": "first_tool_call", "ms_since_vad_end": int((time.monotonic() - self._audio_end_ts) * 1000)})
                        for fc in msg["toolCall"].get("functionCalls", []):
                            cid = fc.get("id", "")
                            if cid:
                                self._pending_tool_calls.add(cid)
                            emit({
                                "event": "tool_call",
                                "call_id": cid,
                                "name": fc.get("name", ""),
                                "args": fc.get("args", {}),
                            })

                    if "serverContent" in msg:
                        sc = msg["serverContent"]
                        if sc.get("interrupted"):
                            self.interrupt()
                        if "inputTranscription" in sc:
                            t = (sc["inputTranscription"].get("text") or "").strip()
                            if t:
                                emit({"event": "input_transcript", "text": t})
                        if "outputTranscription" in sc:
                            t = (sc["outputTranscription"].get("text") or "").strip()
                            if t:
                                emit({"event": "output_transcript", "text": t})
                        if "modelTurn" in sc:
                            if self._audio_end_ts > 0 and not self._turn_first_resp_reported:
                                self._turn_first_resp_reported = True
                                emit({"event": "latency", "stage": "first_model_response", "ms_since_vad_end": int((time.monotonic() - self._audio_end_ts) * 1000)})
                            for part in sc["modelTurn"].get("parts", []):
                                inline = part.get("inlineData") or {}
                                mime = (inline.get("mimeType") or "").lower()
                                data_b64 = inline.get("data")
                                if data_b64 and "audio/pcm" in mime:
                                    self.player.push(base64.b64decode(data_b64))
                                    if self.state != "speaking":
                                        self.set_state("speaking", "Gemini Live speaking")
                                elif "text" in part and part["text"]:
                                    emit({"event": "output_transcript", "text": part["text"]})
                        if sc.get("turnComplete"):
                            emit({"event": "turn_complete"})
                            if not self.player.active and self.state == "speaking":
                                self.set_state("listening", "Ready")

                    if "usageMetadata" in msg:
                        um = msg["usageMetadata"]
                        emit({
                            "event": "usage",
                            "total_tokens": um.get("totalTokenCount", 0),
                        })
            except Exception as exc:
                code = getattr(exc, "code", None)
                reason = redact(str(getattr(exc, "reason", "") or exc))
                log_err(f"recv_server closed code={code} reason={reason}")
                raise RuntimeError(f"WS closed (code={code}): {reason}") from exc

        async def watchdog():
            last_out_lvl_ts = 0.0
            while not self.stop_event.is_set():
                await asyncio.sleep(0.09)
                now = time.monotonic()
                if self.player.active and (now - last_out_lvl_ts) >= 0.085:
                    emit({"event": "audio_level", "kind": "out", "level": round(self.player.last_rms, 3)})
                    last_out_lvl_ts = now
                elapsed = now - (self.session_started_at or now)
                rem = self.max_session_secs - elapsed
                if rem <= 300 and not self.warned_limit and rem > 0:
                    self.warned_limit = True
                    emit({"event": "session_warning", "remaining_secs": int(rem)})
                if rem <= 0:
                    emit({"event": "session_limit_reached", "elapsed_secs": int(elapsed)})
                    self.stop_event.set()
                    await ws.close()
                    return

        tasks = [
            asyncio.create_task(send_audio()),
            asyncio.create_task(recv_server()),
            asyncio.create_task(watchdog()),
        ]
        done, pending = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        for p in pending:
            p.cancel()
        for d in done:
            exc = d.exception()
            if exc is not None:
                raise exc

    async def handle_command(self, line: str) -> None:
        line = line.strip()
        if not line:
            return
        req_id = None
        try:
            req = json.loads(line)
            if not isinstance(req, dict):
                emit({"event": "ack", "ok": False, "error": "Request must be a JSON object."})
                return
            req_id = req.get("id")
            cmd = (req.get("cmd") or "").strip().lower()

            if cmd == "ping":
                emit({"event": "ack", "id": req_id, "ok": True, "model": PINNED_MODEL, "state": self.state})
            elif cmd == "status":
                _, src = load_gemini_api_key()
                emit({
                    "event": "ack",
                    "id": req_id,
                    "ok": True,
                    "model": PINNED_MODEL,
                    "state": self.state,
                    "muted": self.muted,
                    "key_source": src,
                    "has_resumption_handle": bool(self.resume_handle),
                    "frames_sent": self.frames_sent,
                    "frame_bytes_sent": self.frame_bytes_sent,
                    "reconnect_count": self.reconnect_count,
                    "uptime_secs": int(time.monotonic() - self.session_started_at) if self.session_started_at else 0,
                    "max_session_secs": self.max_session_secs,
                })
            elif cmd == "connect":
                if "max_session_minutes" in req:
                    mins = max(1, min(int(req["max_session_minutes"]), 60))
                    self.max_session_secs = mins * 60
                if self._session_task is None or self._session_task.done():
                    self._session_task = asyncio.create_task(self.run_session())
                    emit({"event": "ack", "id": req_id, "ok": True, "started": True})
                else:
                    emit({"event": "ack", "id": req_id, "ok": True, "started": False, "note": "already connected"})
            elif cmd == "disconnect":
                self.stop_event.set()
                if self.ws is not None:
                    await self.ws.close()
                emit({"event": "ack", "id": req_id, "ok": True})
            elif cmd == "set_muted":
                self.muted = bool(req.get("muted", False))
                emit({"event": "ack", "id": req_id, "ok": True, "muted": self.muted})
            elif cmd == "interrupt":
                self.interrupt()
                emit({"event": "ack", "id": req_id, "ok": True})
            elif cmd == "send_text":
                await self.send_text(str(req.get("text", "")))
                emit({"event": "ack", "id": req_id, "ok": True})
            elif cmd == "send_frame":
                await self.send_frame(
                    str(req.get("mime", "image/jpeg")),
                    str(req.get("data", "")),
                    str(req.get("window", "")),
                    int(req.get("frame_w", 0)),
                    int(req.get("frame_h", 0)),
                    int(req.get("desktop_x", 0)),
                    int(req.get("desktop_y", 0)),
                    int(req.get("desktop_w", 0)),
                    int(req.get("desktop_h", 0)),
                    str(req.get("uia_hint", "")),
                )
                emit({"event": "ack", "id": req_id, "ok": True, "frames_sent": self.frames_sent})
            elif cmd == "tool_result":
                await self.send_tool_response(
                    str(req.get("call_id", "")),
                    str(req.get("name", "")),
                    req.get("result") if isinstance(req.get("result"), dict) else {"output": str(req.get("result", ""))},
                )
                emit({"event": "ack", "id": req_id, "ok": True})
            elif cmd == "quit":
                self.quit_requested = True
                self.stop_event.set()
                if self.ws is not None:
                    await self.ws.close()
                emit({"event": "ack", "id": req_id, "ok": True, "bye": True})
            else:
                emit({"event": "ack", "id": req_id, "ok": False, "error": f"Unknown command: {cmd}"})
        except json.JSONDecodeError as exc:
            emit({"event": "ack", "id": req_id, "ok": False, "error": f"Malformed JSON: {exc}"})
        except Exception as exc:
            emit({"event": "ack", "id": req_id, "ok": False, "error": redact(str(exc))})

    async def serve(self, auto_connect: bool = False) -> None:
        self._loop = asyncio.get_running_loop()
        emit({
            "event": "ready",
            "model": PINNED_MODEL,
            "audio_in_hz": INPUT_SAMPLE_RATE,
            "audio_out_hz": OUTPUT_SAMPLE_RATE,
            "max_session_secs": self.max_session_secs,
        })
        if auto_connect:
            self._session_task = asyncio.create_task(self.run_session())

        cmd_queue: asyncio.Queue[str | None] = asyncio.Queue()

        def stdin_reader():
            for line in sys.stdin:
                self._loop.call_soon_threadsafe(cmd_queue.put_nowait, line)
            self._loop.call_soon_threadsafe(cmd_queue.put_nowait, None)

        threading.Thread(target=stdin_reader, daemon=True).start()

        while not self.quit_requested:
            item = await cmd_queue.get()
            if item is None:
                self.quit_requested = True
                self.stop_event.set()
                break
            await self.handle_command(item)

        if self._session_task is not None and not self._session_task.done():
            self.stop_event.set()
            try:
                await asyncio.wait_for(self._session_task, timeout=2.0)
            except Exception:
                self._session_task.cancel()
        self._stop_audio_io()
        log_err("exiting cleanly")


def main() -> None:
    global PINNED_MODEL
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
        sys.stderr.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    parser = argparse.ArgumentParser()
    parser.add_argument("--auto-connect", action="store_true")
    parser.add_argument("--no-audio", action="store_true", help="Disable mic/speaker streams for headless tests")
    parser.add_argument("--device", type=int, default=None, help="Microphone input device index")
    parser.add_argument("--max-session-minutes", type=int, default=DEFAULT_MAX_SESSION_MINUTES)
    parser.add_argument("--model", type=str, default=PINNED_MODEL)
    args = parser.parse_args()

    req_model = (args.model or PINNED_MODEL).strip()
    if req_model not in ALLOWED_BIDI_MODELS:
        emit({"event": "auth_error", "detail": f"Model '{req_model}' is incompatible with BidiGenerateContent or disabled under zero-cost policy. Allowed: {', '.join(ALLOWED_BIDI_MODELS)}"})
        return
    PINNED_MODEL = req_model

    worker = GeminiLiveWorker(
        max_session_minutes=args.max_session_minutes,
        mic_device=args.device,
        no_audio=args.no_audio,
    )
    asyncio.run(worker.serve(auto_connect=args.auto_connect))


if __name__ == "__main__":
    main()
