//! Typed tool protocol, argument validation, permission enforcement, execution,
//! and postcondition verification for the SkyDesk agent runtime.

#![allow(dead_code)]

use crate::engine::{self, Action};
use crate::info_tools;
use crate::security::{self, PermissionLevel};
use crate::win;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub execution_id: u64,
    #[serde(default)]
    pub executed: bool,
    #[serde(default)]
    pub observed: bool,
    #[serde(default = "default_ver_state")]
    pub verification_state: String,
    pub ok: bool,
    pub verified: bool,
    /// Interaction dispatcher tier: `browser_semantic` | `windows_uia` | `shared_pointer` | `local`.
    #[serde(default = "default_tier")]
    pub tier: String,
    /// Honest indicator: `false` for Tier 1/2 semantic calls, `true` only when physical mouse moves.
    #[serde(default)]
    pub moved_physical_cursor: bool,
    /// Observation ID associated with this action's state check (0 if none).
    #[serde(default)]
    pub observation_id: u64,
    pub output: String,
    #[serde(default)]
    pub items: Vec<String>,
    pub elapsed_ms: u64,
}

fn default_ver_state() -> String {
    "not_observed".to_string()
}

fn default_tier() -> String {
    "local".to_string()
}

/// Authoritative, contradiction-free tool contract & routing policy injected into
/// every reasoning provider (REST or Live).
pub fn tool_catalog_prompt() -> &'static str {
    r##"Available tools — AUTHORITATIVE EXECUTION POLICY:
1. Browser tasks: CDP/DOM semantic tools -> UIA -> visual fallback.
2. Native Windows tasks: UIA semantic controls -> Win32 APIs -> visual fallback.
3. Structured apps (e.g. chess): Application adapter (`chess_*`) -> semantic -> visual fallback.
4. Unknown/custom interfaces: Observe first -> act -> verify before continuing.
5. MULTI-STEP EFFICIENCY: For deterministic multi-step workflows, delegate ONCE with `delegate_task` (DAG with parallel independent branches) OR batch with `run_batch` / `browser_fill_form` / `uia_fill_form`. Do NOT call the model between deterministic local steps! Reserve single-step observe-before-act ONLY for uncertain Tier 3 coordinate clicks/drags or consequential actions.

Task Delegation & Supervision (preferred for multi-step workflows):
- delegate_task {"objective": "...", "steps": [{"id": "s1", "description": "...", "tool": "...", "args": {}, "depends_on": []}]} -> runs DAG independently (parallel safe workers!)
- get_task_status {"task_id": ""} -> inspect state, verification, approvals, errors
- get_task_progress {"after_seq": 0} -> structured progress events
- pause_task {"task_id": ""} | resume_task {"task_id": "", "approve_pending": false} | cancel_task {"task_id": "", "reason": "..."}
- redirect_task {"task_id": "", "instruction": "...", "steps": [...]} -> update unstarted steps keeping completed work
- verify_task_result {"task_id": ""} -> audit actual evidence across every step
- plan_task {"steps": [{"description": "...", "expected": "...", "risky": false}]}
- update_step {"step_id": 1, "status": "completed|failed|blocked", "observation": "...", "verified": true}

Desktop & Semantic UI Automation (NO physical mouse movement when pattern supported):
- get_active_window {} -> title of focused window
- get_open_windows {} -> list of visible window titles
- get_desktop_state {} -> active window + open windows summary
- uia_snapshot {"max_elements": 35} -> numbered interactive controls in active window
- uia_invoke {"handle": 123, "target_id": 1} -> invoke semantically (no mouse move!)
- uia_set_value {"handle": 123, "target_id": 1, "value": "..."} -> UIA ValuePattern + readback
- uia_toggle {"handle": 123, "target_id": 1, "checked": true} -> state-aware UIA TogglePattern (never blind-toggles!)
- uia_inspect_dropdown {"handle": 123, "target_id": 1} -> expands ComboBox/Menu and lists real options (incl. desktop popups)
- uia_select_dropdown {"handle": 123, "target_id": 1, "option": "English"} -> opens, selects across subtree/desktop popups & verifies
- uia_select {"handle": 123, "target_id": 1} -> UIA SelectionItemPattern + readback
- uia_expand_collapse {"handle": 123, "target_id": 1, "expand": true}
- uia_set_range_value {"handle": 123, "target_id": 1, "value": 5} -> UIA RangeValuePattern / calibrated drag for sliders & spinners (verified!)
- uia_find_and_reveal {"query": "Start", "max_scrolls": 6} -> discovers visible OR off-screen UIA controls, scrolls ScrollPattern containers/ScrollIntoView to reveal them, and returns fresh bounds + enabled state
- uia_scroll_containers {} -> lists real ScrollPattern containers with scroll percentages
- uia_scroll_container {"target_id": 1, "direction": "down", "amount": 1} -> scrolls a specific container and verifies percent change
- uia_inspect_hierarchy {"max_nodes": 80} -> structured hierarchy with scroll containers, offscreen/clipped flags, and UIA patterns
- uia_act_in_context {"context": "5 min", "target": "Start", "action": "invoke"} -> UNIVERSAL container-scoped navigation & action! ALWAYS use this when repeated cards/rows share button names (multiple timers, settings toggles, list items, notifications) — finds the card even if off-screen, scrolls its owning container into view, executes via UIA->Keyboard->Mouse, and verifies real card state change!
- browser_list_accounts {} -> lists visible accounts on Google/web account choosers & detects CAPTCHA/MFA/password gates
- browser_select_account {"query": "user@example.com"} -> matches explicitly, asks on ambiguity, hands off on auth gates, verifies navigation
- capture_screen {} -> capture primary display PNG

Input fallback (full virtual-desktop coords, multi-monitor & DPI safe — observe after uncertain visual actions!):
- move_mouse {"x": 500, "y": 300}
- click {"x": 500, "y": 300} OR {"label": "Save"}
- double_click {"x": 500, "y": 300}
- right_click {"x": 500, "y": 300}
- drag {"start_x": 100, "start_y": 200, "end_x": 400, "end_y": 500} -> geometry-guarded drag (never resizes windows)
- type_text {"text": "..."} -> natural Unicode keyboard typing (focus-checked) -> clipboard fallback
- press_key {"key": "enter"}
- hotkey {"keys": "ctrl+s"}
- press_keys {"keys": "ctrl+s"}
- scroll {"direction": "down", "amount": 1} -> conservative 1-notch default (check result before extra scrolling)
- adjust_numeric {"selector": "#qty", "delta": 1} -> semantic numeric +/- with readback & direction check
- verify_screen_change {} -> capture fresh screen thumbnail & report visual change score

Applications:
- application_search {"query": "...", "limit": 8} -> search installed & running apps (Start Menu, Registry, Store/UWP, live windows)
- application_resolve {"query": "..."} -> multi-stage resolver (exact/normalized/fuzzy/semantic/disambiguation)
- application_open {"app": "..."} -> resolve, activate preserving state if running, else launch via exe/shortcut/UWP AppID & verify window
- application_list_running {} -> list usable windows with PID, HWND, exe stem, monitor, DPI, state, rect
- application_activate {"app": "..."} -> focus running app window preserving exact maximized/restored/minimized state
- inspect_dialog {"title": ""} -> read REAL open Win32/error dialogs, visible body text, and verified buttons (never invent buttons!)
- dismiss_dialog {"hwnd": 0, "button": "OK"} -> click a VERIFIED button on an open dialog & verify dialog closed
- get_desktop_sync_state {} -> authoritative live WinEvent desktop state revision, foreground app, window/dialog counts
- open_application {"app": "chrome"} -> launches & verifies window appeared (uses ApplicationRegistry)
- open_folder {"path": "Downloads"} -> opens directory directly in File Explorer & verifies window appeared (prefer this over double-clicking folders!)
- list_windows {"include_hidden": false} -> list all top-level windows with hwnd, pid, exe, title, state (minimized/normal/maximized/hidden/occluded/not_responding), bounds, DPI
- inspect_window {"hwnd": 0, "title": "", "exe": "", "pid": 0} -> authoritative Win32 state, placement, bounds, occlusion, hung check, foreground status
- focus_window {"hwnd": 0, "title": "", "exe": "", "pid": 0} -> restores if minimized, preserves normal/maximized placement, activates & verifies foreground honestly
- get_window_state {"hwnd": 0, "title": "", "exe": "", "pid": 0} -> returns structured window state (`minimized|normal|maximized|hidden|occluded|not_responding|destroyed`)
- get_window_bounds {"hwnd": 0, "title": "", "exe": "", "pid": 0} -> returns exact bounds, normal placement rect, width, height, DPI, monitor
- wait_for_window {"title": "", "exe": "", "pid": 0, "timeout_ms": 5000} -> polls deterministically until matching window exists
- maximize_window {"hwnd": 0, "title": "", "exe": "", "pid": 0} -> restores first if minimized, calls ShowWindowAsync(SW_MAXIMIZE), verifies IsZoomed & usable bounds (NEVER use Win+Up/Alt+Space/Win+Q hotkeys!)
- minimize_window {"hwnd": 0, "title": "", "exe": "", "pid": 0} -> calls ShowWindowAsync(SW_MINIMIZE) & verifies IsIconic
- restore_window {"hwnd": 0, "title": "", "exe": "", "pid": 0, "require_foreground": false, "show_hidden": false} -> validates HWND, calls ShowWindowAsync(SW_RESTORE), preserves prior placement, distinguishes foreground refusal from restoration
- close_window {"title": "", "confirm_close_all": true} -> ordinary WM_CLOSE (safe; handles unsaved prompts) & verifies closed
- lookup_procedure {"app": "", "version": "", "query": ""} -> check cached verified procedural knowledge before researching
- research_procedure {"app": "", "version": "", "goal": ""} -> rapid zero-key targeted web search (prefers official docs/GitHub) extracting concise actionable steps; NEVER blindly replay without checking live screen!
- save_procedure {"app": "", "version": "", "feature": "", "initial_state": "", "steps": [...], "verification_method": "", "source_url": "", "verified": true} -> persists ONLY verified reusable procedures
- show_desktop {} -> minimizes all non-SkyDesk windows while keeping SkyDesk visible & topmost (NEVER press Win+D!)
- set_timer {"duration": "5 minutes", "label": "Tea"} -> starts a real monotonic countdown timer (persisted, verified running, with expiration notification!)
- pause_timer {"id": 1} | resume_timer {"id": 1} | cancel_timer {"id": 1} | get_timer_status {} -> controls & queries active timers
- understand_app {"max_uia": 40} -> unified multi-source app understanding snapshot (app kind, hwnd, rect, DPI, UIA roles, CDP status, menu/dialog flags) WITHOUT sending screenshots!
- delete_file {"path": "...", "permanent": false} -> moves a single named file/folder to the current user's Recycle Bin via SHFileOperationW (FOF_ALLOWUNDO) and verifies removal
- query_recycle_bin {} -> queries the current interactive user's actual Recycle Bin item count and byte size (SHQueryRecycleBinW)
- empty_recycle_bin {} -> empties the current interactive user's actual Recycle Bin (SHEmptyRecycleBinW) and verifies 0 items remain
- snap_window {"title": "", "side": "top-left|top-right|bottom-left|bottom-right|left|right|top|bottom|center|maximize|custom", "monitor": 0} -> DWM-compensated exact corner/half snapping without Win key or dragging
- switch_application {"title": "chrome"} -> focuses matching window
- close_application {"title": "notepad"} -> sends ordinary WM_CLOSE (safe; app handles unsaved prompts) & verifies closed
- find_ui_element {"query": "search bar at top"} -> adaptive target resolver (CDP -> UIA AutomationId/Name/Role/Region/Ordinal -> visual fallback)
- open_url {"url": "https://..."}
- tile_windows {"app": "chrome", "count": 4}

Browser (Tier 1 CDP semantic — NO physical mouse movement; falls back to UIA/Win32):
- browser_status {} -> detect Edge/Chrome CDP tabs on port 9222
- browser_open_tab {"url": "https://..."} -> checks existing tabs first, opens AT MOST ONE new tab, verifies tab count
- browser_close_tab {"url_contains": "..."} OR {"tab_id": "..."} -> closes matching CDP tab & verifies removed
- browser_navigate {"url": "https://..."} -> navigate & verify URL/title
- browser_find_element {"query": "Submit"} -> find DOM element by accessible name/label/role/text
- browser_select_option {"selector": "#country", "value": "India"} -> select dropdown option & verify readback
- browser_toggle_checkbox {"selector": "#agree", "checked": true} -> set checkbox state & verify readback
- browser_extract_content {} -> extract readable title, URL, headings, links, and body text
- browser_inspect {} -> read URL, title, text preview & interactive DOM elements
- browser_inspect_form {} -> enumerate ALL form fields (incl. below fold), labels, options, required flags & validation errors
- browser_fill_form {"fields": [{"selector": "#name", "value": "Ada"}]} -> batch fill + readback verification + conditional field detection
- browser_click {"selector": "#btn"} OR {"text": "Submit"} -> click & verify (consequential actions require approval!)
- browser_fill {"selector": "#name", "value": "..."} -> fill & verify value
- browser_drag_drop {"source_selector": "#a", "dest_selector": "#b"} -> semantic HTML5 drag/drop without moving physical mouse
- browser_upload_file {"file_path": "C:/path/to/file.png", "selector": "input[type=\"file\"]"} -> real CDP DOM.setFileInputFiles upload (NEVER drag files across desktop!)
- upload_file_dialog {"file_path": "C:/path/to/file.png"} -> fills & confirms native Windows Open/Upload dialog (#32770) via UIA
- scroll_to_element {"selector": "#btn"} OR {"text": "Submit"} -> scrolls until visible, checks occlusion, stops automatically
- browser_element_state {"selector": "#btn"} -> checks exists/visible/interactable/obstructed
- chess_read_board {} -> read live CDP chessboard orientation, turn, FEN, legal count
- chess_legal_moves {"fen": ""} -> all strictly FIDE-legal UCI moves (never guess visually!)
- chess_make_move {"move": "e2e4", "expected_fen": ""} -> validates move legally, executes via CDP, verifies post-move FEN & turn
- get_desktop_context {} -> compact active window, bounds, monitor, open windows, CDP tabs, and task progress
- run_batch {"steps": [{"name": "browser_open_tab", "arguments": {"url": "..."}}, ...]} -> runs 1-10 local steps in ONE fast round-trip with adaptive verification

Information (real zero-cost tools — NEVER guess live facts!):
- get_weather {"location": "Mangaluru", "day_offset": 0}   (0=today, 1=tomorrow, 2..6=upcoming)
- search_web {"query": "..."} -> multi-source snippets (DuckDuckGo + Wikipedia)
- fetch_page {"url": "https://..."} -> fetch & extract readable page text (distinct from snippets)
- get_current_time {}

Files (direct OS filesystem APIs — NEVER drag files in Explorer!):
- list_directory {"path": "Downloads"}
- search_files {"path": "Documents", "query": "report"}
- read_file {"path": "Documents/notes.txt"}
- get_file_metadata {"path": "Downloads/report.pdf"} -> size, extension, modified time, readonly
- create_folder {"path": "Documents/Archive"} -> creates dir & verifies
- copy_file {"source": "...", "destination": "...", "overwrite": false} -> copies & verifies byte size
- move_file {"source": "...", "destination": "...", "overwrite": false} -> moves & verifies src removed + dst exists
- rename_file {"source": "...", "new_name": "final.pdf"} -> safe in-place rename
- open_file {"path": "Documents/notes.txt"} -> opens non-executable file with default handler

Response JSON format (NO markdown fences):
When you need a tool:
{"thought":"brief reasoning","tool_call":{"name":"get_weather","arguments":{"location":"Mangaluru","day_offset":1}},"final_reply":""}
When done (or answering directly):
{"thought":"","tool_call":null,"final_reply":"clear, concise, honest answer based ONLY on observed tool results"}"##
}

pub fn permission_for_tool(call: &ToolCall) -> PermissionLevel {
    match call.name.as_str() {
        // Ordinary WM_CLOSE lets the target app prompt for unsaved work; only force-kill or
        // destructive actions require approval!
        "close_application" => {
            if call.arguments.get("force").and_then(|v| v.as_bool()).unwrap_or(false) {
                PermissionLevel::ConfirmRequired
            } else {
                PermissionLevel::LowRisk
            }
        }
        "browser_click" => {
            let txt = call.arguments.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let sel = call.arguments.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            if security::is_consequential_action(txt) || security::is_consequential_action(sel) {
                PermissionLevel::ConfirmRequired
            } else {
                PermissionLevel::LowRisk
            }
        }
        "click" => {
            let lbl = call.arguments.get("label").and_then(|v| v.as_str()).unwrap_or("");
            if !lbl.is_empty() && security::is_consequential_action(lbl) {
                PermissionLevel::ConfirmRequired
            } else {
                PermissionLevel::LowRisk
            }
        }
        "type_text" => {
            let txt = call.arguments.get("text").and_then(|v| v.as_str()).unwrap_or("");
            security::classify_command_risk(txt)
        }
        "run_batch" => {
            if let Some(arr) = call.arguments.get("steps").and_then(|v| v.as_array()) {
                for item in arr {
                    let sub_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let sub_args = item.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    let sub = ToolCall { id: call.id.clone(), name: sub_name.to_string(), arguments: sub_args };
                    if sub_name != "run_batch" && permission_for_tool(&sub) == PermissionLevel::ConfirmRequired {
                        return PermissionLevel::ConfirmRequired;
                    }
                }
            }
            PermissionLevel::LowRisk
        }
        "copy_file" | "move_file" => {
            if call.arguments.get("overwrite").and_then(|v| v.as_bool()).unwrap_or(false) {
                PermissionLevel::ConfirmRequired
            } else {
                PermissionLevel::LowRisk
            }
        }
        "delete_file" => {
            let p = call.arguments.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let perm = call.arguments.get("permanent").and_then(|v| v.as_bool()).unwrap_or(false);
            if perm || p.trim().is_empty() || p.contains('*') || p.contains('?') {
                PermissionLevel::ConfirmRequired
            } else {
                PermissionLevel::LowRisk
            }
        }
        "open_application" | "application_open" => {
            let app = call.arguments.get("app").and_then(|v| v.as_str()).unwrap_or("");
            security::classify_command_risk(app)
        }
        _ => PermissionLevel::LowRisk,
    }
}

fn infer_tier(call: &ToolCall) -> crate::agent::ledger::InteractionTier {
    use crate::agent::ledger::InteractionTier;
    match call.name.as_str() {
        "browser_status"
        | "browser_open_tab"
        | "browser_close_tab"
        | "browser_navigate"
        | "browser_find_element"
        | "browser_select_option"
        | "browser_toggle_checkbox"
        | "browser_list_accounts"
        | "browser_select_account"
        | "browser_extract_content"
        | "browser_inspect"
        | "browser_inspect_form"
        | "browser_fill_form"
        | "browser_click"
        | "browser_fill"
        | "browser_drag_drop"
        | "browser_upload_file"
        | "scroll_to_element"
        | "browser_element_state"
        | "adjust_numeric" => InteractionTier::BrowserSemantic,
        "uia_snapshot"
        | "find_ui_element"
        | "uia_invoke"
        | "uia_set_value"
        | "uia_fill_form"
        | "uia_set_range_value"
        | "uia_toggle"
        | "uia_select"
        | "uia_inspect_dropdown"
        | "uia_select_dropdown"
        | "uia_find_and_reveal"
        | "uia_scroll_containers"
        | "uia_scroll_container"
        | "uia_inspect_hierarchy"
        | "uia_act_in_context"
        | "uia_expand_collapse"
        | "upload_file_dialog" => InteractionTier::WindowsUia,
        "move_mouse" | "double_click" | "right_click" | "drag" | "scroll" => InteractionTier::SharedPointer,
        "click" => {
            if call.arguments.get("label").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty()) {
                InteractionTier::WindowsUia
            } else {
                InteractionTier::SharedPointer
            }
        }
        _ => InteractionTier::Local,
    }
}

fn resolve_point(args: &Value, nx_key: &str, ny_key: &str, x_key: &str, y_key: &str) -> Result<(i32, i32), String> {
    if let (Some(nx), Some(ny)) = (args.get(nx_key).and_then(|v| v.as_f64()), args.get(ny_key).and_then(|v| v.as_f64())) {
        let mon = crate::screen_perception::active_monitor()
            .ok_or_else(|| "No monitor available for coordinate conversion.".to_string())?;
        return crate::screen_perception::frame_norm_to_desktop(nx, ny, &mon);
    }
    if let (Some(x), Some(y)) = (args.get(x_key).and_then(|v| v.as_i64()), args.get(y_key).and_then(|v| v.as_i64())) {
        return Ok((x as i32, y as i32));
    }
    Err(format!("Provide `{nx_key}`,`{ny_key}` (0..1000 normalized) or `{x_key}`,`{y_key}` (pixels)."))
}

/// Returns true for mutating desktop tools that require a fresh post-action screenshot + UIA observation.
pub fn needs_post_action_observation(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "click"
            | "double_click"
            | "right_click"
            | "drag"
            | "scroll"
            | "type_text"
            | "press_key"
            | "hotkey"
            | "press_keys"
            | "open_application"
            | "application_open"
            | "application_activate"
            | "open_folder"
            | "maximize_window"
            | "minimize_window"
            | "restore_window"
            | "focus_window"
            | "close_window"
            | "snap_window"
            | "show_desktop"
            | "switch_application"
            | "close_application"
            | "uia_invoke"
            | "uia_set_value"
            | "uia_fill_form"
            | "uia_toggle"
            | "uia_select"
            | "uia_select_dropdown"
            | "uia_scroll_container"
            | "uia_act_in_context"
            | "browser_navigate"
            | "browser_open_tab"
            | "browser_click"
            | "browser_fill_form"
            | "browser_select_account"
            | "browser_drag_drop"
            | "browser_upload_file"
            | "upload_file_dialog"
            | "scroll_to_element"
            | "run_batch"
            | "adjust_numeric"
            | "uia_set_range_value"
    )
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) || security::is_killed() {
        Err("Cancelled by user / emergency stop.".to_string())
    } else {
        Ok(())
    }
}

/// Executes a single validated tool call with real postcondition verification.
pub fn execute_tool(
    call: &ToolCall,
    cursor_speed: &str,
    cancel: &AtomicBool,
    allow_risky: bool,
) -> ToolResult {
    execute_tool_with_opts(call, cursor_speed, "natural", 18, 1, cancel, allow_risky)
}

#[allow(clippy::too_many_arguments)]
pub fn execute_tool_with_opts(
    call: &ToolCall,
    cursor_speed: &str,
    typing_mode: &str,
    typing_delay_ms: u64,
    scroll_default_notches: i32,
    cancel: &AtomicBool,
    allow_risky: bool,
) -> ToolResult {
    let start = Instant::now();
    let tier = infer_tier(call);
    let fail = |msg: String| ToolResult {
        call_id: call.id.clone(),
        name: call.name.clone(),
        execution_id: 0,
        executed: false,
        observed: false,
        verification_state: "failed".to_string(),
        ok: false,
        verified: false,
        tier: tier.as_str().to_string(),
        moved_physical_cursor: false,
        observation_id: crate::screen_perception::last_observation_id(),
        output: security::redact_secrets(&msg),
        items: vec![],
        elapsed_ms: start.elapsed().as_millis() as u64,
    };

    if let Err(e) = check_cancelled(cancel) {
        return fail(e);
    }

    if !allow_risky && permission_for_tool(call) == PermissionLevel::ConfirmRequired {
        return fail(format!(
            "AWAITING_CONFIRMATION: Tool `{}` with {} requires explicit user confirmation.",
            call.name, call.arguments
        ));
    }

    let args = &call.arguments;
    let speed_px = engine::cursor_speed_px_per_sec(cursor_speed);

    let outcome: Result<(String, bool, Vec<String>), String> = (|| match call.name.as_str() {
        "get_active_window" => {
            let title = win::foreground_window_title();
            let text = if title.is_empty() { "(no active window)".to_string() } else { title };
            Ok((text, true, vec![]))
        }
        "get_open_windows" => {
            let wins = win::list_open_windows();
            if wins.is_empty() {
                Ok(("No visible desktop windows found.".to_string(), true, vec![]))
            } else {
                let items: Vec<String> = wins.iter().map(|(_, t)| t.clone()).collect();
                Ok((items.join("\n"), true, items))
            }
        }
        "get_desktop_state" => {
            let active = win::foreground_window_title();
            let wins: Vec<String> = win::list_open_windows().into_iter().take(15).map(|(_, t)| t).collect();
            let body = format!(
                "Active window: {}\nOpen windows ({}):\n{}",
                if active.is_empty() { "(none)" } else { &active },
                wins.len(),
                wins.join("\n")
            );
            Ok((body, true, wins))
        }
        "uia_snapshot" => {
            let max_el = args.get("max_elements").and_then(|v| v.as_u64()).unwrap_or(35).min(60) as usize;
            engine::uia_snapshot(max_el).map(|s| (security::fence_untrusted_data("uia_tree", &s), true, vec![]))
        }
        "uia_invoke" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            if handle == 0 || target_id <= 0 {
                Err("uia_invoke requires valid positive `handle` and `target_id`.".to_string())
            } else {
                check_cancelled(cancel)?;
                crate::uia_worker::invoke_semantic(handle, target_id).map(|s| (s, true, vec![]))
            }
        }
        "uia_set_value" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            let val = args.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if handle == 0 || target_id <= 0 {
                Err("uia_set_value requires valid positive `handle` and `target_id`.".to_string())
            } else {
                check_cancelled(cancel)?;
                crate::uia_worker::set_value(handle, target_id, val).and_then(|v| {
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                    let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                    if ok { Ok((s, ver, vec![])) } else { Err(s) }
                })
            }
        }
        "uia_fill_form" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let fields = args.get("fields").cloned().unwrap_or_else(|| json!([]));
            if handle == 0 {
                Err("uia_fill_form requires valid positive `handle` from uia_snapshot.".to_string())
            } else {
                check_cancelled(cancel)?;
                crate::uia_worker::fill_form(handle, fields).and_then(|v| {
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                    let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                    if ok { Ok((s, ver, vec![])) } else { Err(s) }
                })
            }
        }
        "uia_toggle" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            let checked = args.get("checked").and_then(|v| v.as_bool());
            check_cancelled(cancel)?;
            crate::uia_worker::toggle_state(handle, target_id, checked).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_inspect_dropdown" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            check_cancelled(cancel)?;
            crate::uia_worker::inspect_dropdown(handle, target_id).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_select_dropdown" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            let option = args.get("option").or_else(|| args.get("value")).and_then(|v| v.as_str()).unwrap_or("");
            let index = args.get("index").and_then(|v| v.as_i64()).unwrap_or(-1);
            check_cancelled(cancel)?;
            crate::uia_worker::select_dropdown_option(handle, target_id, option, index).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_select" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            check_cancelled(cancel)?;
            crate::uia_worker::select_item(handle, target_id).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_expand_collapse" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            let expand = args.get("expand").and_then(|v| v.as_bool()).unwrap_or(true);
            check_cancelled(cancel)?;
            crate::uia_worker::expand_collapse(handle, target_id, expand).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_set_range_value" => {
            let handle = args.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
            let target_id = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(-1);
            let value = args.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0);
            check_cancelled(cancel)?;
            crate::uia_worker::set_range_value(handle, target_id, value).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "adjust_numeric" => {
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let delta = args.get("delta").and_then(|v| v.as_f64());
            let target_val = args.get("target_value").and_then(|v| v.as_f64());
            if sel.is_empty() {
                Err("adjust_numeric requires CSS `selector` (or use `uia_set_range_value` for native Windows controls).".to_string())
            } else {
                check_cancelled(cancel)?;
                crate::browser::adjust_numeric(sel, delta, target_val).and_then(|v| {
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                    let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                    if ok { Ok((s, ver, vec![])) } else { Err(s) }
                })
            }
        }
        "capture_screen" => engine::take_screenshot()
            .map(|(p, sz)| (format!("Captured {} ({} KB)", p.display(), (sz / 1024).max(1)), true, vec![])),
        "click" | "double_click" | "right_click" => {
            let button = if call.name == "right_click" { "right" } else { "left" };
            let count = if call.name == "double_click" { 2u8 } else { 1u8 };
            if let Some(label) = args.get("label").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                check_cancelled(cancel)?;
                use crate::agent::adaptive_exec::{execute_with_fallback, ExecMethod, MethodOutcome, RetryPolicy};

                // Discover target ONCE (including OFF-SCREEN controls via ScrollPattern/ScrollIntoView!).
                let mut target_info: Option<(i64, i64, String, [i32; 4], bool, bool)> = None;
                if let Ok(v) = crate::uia_worker::find_and_reveal(label, 6) {
                    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                        let handle = v.get("handle").and_then(|h| h.as_i64()).unwrap_or(0);
                        let id = v.get("id").and_then(|i| i.as_i64()).unwrap_or(-1);
                        let name = v.get("name").and_then(|n| n.as_str()).unwrap_or(label).to_string();
                        let enabled = v.get("enabled").and_then(|b| b.as_bool()).unwrap_or(true);
                        let scrolled = v.get("scrolled").and_then(|b| b.as_bool()).unwrap_or(false);
                        let rect = v
                            .get("bounds")
                            .and_then(|b| b.as_array())
                            .filter(|a| a.len() == 4)
                            .map(|a| [
                                a[0].as_i64().unwrap_or(0) as i32,
                                a[1].as_i64().unwrap_or(0) as i32,
                                a[2].as_i64().unwrap_or(0) as i32,
                                a[3].as_i64().unwrap_or(0) as i32,
                            ])
                            .unwrap_or([0, 0, 0, 0]);
                        target_info = Some((handle, id, name, rect, enabled, scrolled));
                    }
                }

                let win32_fallback = win::find_control_by_name(label);
                if target_info.is_none() && win32_fallback.is_none() {
                    return Err(format!("Target “{label}” not found (even after scrolling accessible containers)."));
                }

                // Multi-method adaptive execution: UIA Semantic -> Keyboard Activate -> Calibrated Mouse!
                let mut methods: Vec<(ExecMethod, Box<dyn FnMut(usize) -> MethodOutcome>)> = Vec::new();
                if let Some((handle, id, ref name, rect, enabled, scrolled)) = target_info {
                    let n1 = name.clone();
                    methods.push((
                        ExecMethod::UiaSemantic,
                        Box::new(move |_att| {
                            if !enabled {
                                return MethodOutcome {
                                    ok: false, verified: false, state_changed: false, new_transient_evidence: false,
                                    detail: format!("Button “{n1}” is disabled and cannot be clicked."),
                                };
                            }
                            match crate::uia_worker::invoke_semantic(handle, id) {
                                Ok(_) => MethodOutcome {
                                    ok: true, verified: true, state_changed: true, new_transient_evidence: false,
                                    detail: format!("Clicked “{n1}” via UI Automation (semantic{}).", if scrolled { ", revealed by scrolling" } else { "" }),
                                },
                                Err(e) => MethodOutcome {
                                    ok: false, verified: false, state_changed: false, new_transient_evidence: false,
                                    detail: format!("UIA pattern failed on “{n1}”: {e}"),
                                },
                            }
                        }),
                    ));
                    let n2 = name.clone();
                    methods.push((
                        ExecMethod::Keyboard,
                        Box::new(move |_att| match crate::uia_worker::keyboard_activate(handle, id) {
                            Ok(_) => MethodOutcome {
                                ok: true, verified: true, state_changed: true, new_transient_evidence: false,
                                detail: format!("Activated “{n2}” via Keyboard fallback (focus + Enter/Space)."),
                            },
                            Err(e) => MethodOutcome {
                                ok: false, verified: false, state_changed: false, new_transient_evidence: false,
                                detail: e,
                            },
                        }),
                    ));
                    let n3 = name.clone();
                    methods.push((
                        ExecMethod::Mouse,
                        Box::new(move |_att| match crate::coords::safe_rect_center(rect) {
                            Ok((cx, cy)) => match win::click_with_virtual_cursor(cx, cy, button, count, speed_px, true) {
                                Ok(msg) => MethodOutcome {
                                    ok: true, verified: true, state_changed: true, new_transient_evidence: false,
                                    detail: format!("Clicked “{n3}” via calibrated Mouse fallback: {msg}"),
                                },
                                Err(e) => MethodOutcome {
                                    ok: false, verified: false, state_changed: false, new_transient_evidence: false,
                                    detail: e,
                                },
                            },
                            Err(e) => MethodOutcome {
                                ok: false, verified: false, state_changed: false, new_transient_evidence: false,
                                detail: format!("Coordinates incorrect: {e}"),
                            },
                        }),
                    ));
                } else if let Some((x, y, matched)) = win32_fallback {
                    methods.push((
                        ExecMethod::Mouse,
                        Box::new(move |_att| match win::click_with_virtual_cursor(x, y, button, count, speed_px, true) {
                            Ok(msg) => MethodOutcome {
                                ok: true, verified: true, state_changed: true, new_transient_evidence: false,
                                detail: format!("Clicked control “{matched}” via Win32 Mouse: {msg}"),
                            },
                            Err(e) => MethodOutcome {
                                ok: false, verified: false, state_changed: false, new_transient_evidence: false,
                                detail: e,
                            },
                        }),
                    ));
                }

                let adaptive = execute_with_fallback(label, &RetryPolicy::default(), methods);
                crate::diagnostics::record(
                    0,
                    "adaptive_click",
                    adaptive.ok,
                    format!(
                        "label='{label}' ok={} attempts={} recoveries={} reason={}",
                        adaptive.ok, adaptive.total_attempts, adaptive.recovery_cycles, adaptive.stopped_reason
                    ),
                );
                if adaptive.ok {
                    Ok((adaptive.summary, adaptive.verified, vec![]))
                } else {
                    Err(adaptive.summary)
                }
            } else if args.get("norm_x").is_some() || args.get("x").is_some() {
                let (px, py) = resolve_point(args, "norm_x", "norm_y", "x", "y")?;
                check_cancelled(cancel)?;
                win::click_with_virtual_cursor(px, py, button, count, speed_px, true)
                    .map(|msg| (format!("{msg} (at desktop {px},{py})"), false, vec![]))
            } else {
                Err("click requires `label`, or `norm_x`/`norm_y` (0..1000), or `x`/`y`.".to_string())
            }
        }
        "move_mouse" => {
            let (px, py) = resolve_point(args, "norm_x", "norm_y", "x", "y")?;
            check_cancelled(cancel)?;
            crate::cursor_overlay::send(crate::cursor_overlay::CursorCmd::MoveTo {
                x: px,
                y: py,
                px_per_sec: speed_px,
            });
            win::mouse_move_abs(px, py)
                .map(|_| (format!("Moved mouse to desktop {px},{py}."), true, vec![]))
        }
        "drag" => {
            let (sx, sy) = resolve_point(args, "start_norm_x", "start_norm_y", "start_x", "start_y")?;
            let (ex, ey) = resolve_point(args, "end_norm_x", "end_norm_y", "end_x", "end_y")?;
            check_cancelled(cancel)?;
            win::drag_cancellable(sx, sy, ex, ey, cancel)
                .map(|m| (m, false, vec![])) // pair with verify_screen_change for visual verification
        }
        "verify_screen_change" => {
            let mut sched = crate::screen_perception::ScreenScheduler::default();
            sched.poll_next(true).and_then(|opt| match opt {
                Some(f) => Ok((
                    format!(
                        "Captured monitor {} ({}x{}, {} KB JPEG, active window: {}).",
                        f.monitor.index,
                        f.width,
                        f.height,
                        (f.byte_len / 1024).max(1),
                        if f.window_title.is_empty() { "(none)" } else { &f.window_title }
                    ),
                    true,
                    vec![],
                )),
                None => Err("Screen capture skipped (sensitive window active).".to_string()),
            })
        }
        "type_text" => {
            let txt = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            if txt.is_empty() {
                Err("type_text requires non-empty `text`.".to_string())
            } else if win::is_password_manager_title(&win::foreground_window_title()) && !allow_risky {
                Err("AWAITING_CONFIRMATION: Refused blind typing inside a dedicated password manager or OS credential prompt.".to_string())
            } else {
                check_cancelled(cancel)?;
                // 1. Browser DOM fill when selector is supplied.
                if let Some(sel) = args.get("selector").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                    let v = crate::browser::fill(sel, txt)?;
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                    if ok {
                        return Ok((format!("Filled `{sel}` via browser DOM ({} chars).", txt.chars().count()), ver, vec![]));
                    }
                }
                // 2. Prefer reliable atomic clipboard paste (CF_UNICODETEXT + Ctrl+V + 220ms settle + restore)
                //    for Notepad (Win11 RichEditD2DPT drops/repeats per-char events!), multiline, or long text!
                let use_clipboard = typing_mode == "clipboard"
                    || win::is_notepad_foreground()
                    || txt.contains('\n')
                    || txt.chars().count() > 36;
                let method = if use_clipboard {
                    win::type_text_clipboard_or_unicode(txt, cancel)?.to_string()
                } else {
                    let delay = if typing_mode == "instant" { 2 } else { typing_delay_ms };
                    match win::type_text_natural_cancellable(txt, delay, cancel) {
                        Ok(_) => "natural_keyboard".to_string(),
                        Err(e) if e.contains("cancelled") || e.contains("focus changed") => return Err(e),
                        Err(_) => win::type_text_clipboard_or_unicode(txt, cancel)?.to_string(),
                    }
                };
                let probe = crate::uia_worker::read_focused_value();
                if let Some(val) = probe {
                    let norm_val = val.replace("\r\n", "\n").replace('\r', "\n");
                    let norm_txt = txt.replace("\r\n", "\n").replace('\r', "\n");
                    let matched = norm_val.contains(&norm_txt);
                    Ok((
                        format!(
                            "Typed {} char(s) via {method} ({}).",
                            txt.chars().count(),
                            if matched { "verified exact match via UIA readback" } else { "UIA readback did not match — unverified; do not blind-retry" }
                        ),
                        matched,
                        vec![],
                    ))
                } else {
                    Ok((
                        format!(
                            "Typed {} char(s) via {method} (attempted; focused control value not readable for verification).",
                            txt.chars().count()
                        ),
                        false,
                        vec![],
                    ))
                }
            }
        }
        "press_key" => {
            let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("");
            if key.is_empty() {
                Err("press_key requires non-empty `key`.".to_string())
            } else {
                check_cancelled(cancel)?;
                win::press_keys(key).map(|m| (m, true, vec![]))
            }
        }
        "hotkey" | "press_keys" => {
            let keys = args.get("keys").and_then(|v| v.as_str()).unwrap_or("");
            if keys.is_empty() {
                Err("hotkey/press_keys requires non-empty `keys`.".to_string())
            } else {
                check_cancelled(cancel)?;
                win::press_keys(keys).map(|m| (m, true, vec![]))
            }
        }
        "scroll" => {
            let dir = args.get("direction").and_then(|v| v.as_str()).unwrap_or("down");
            let def_amt = scroll_default_notches.clamp(1, 3) as i64;
            let amt = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(def_amt).clamp(1, 6) as i32;
            let has_target = args.get("norm_x").is_some() || args.get("x").is_some()
                || args.get("label").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty());
            check_cancelled(cancel)?;
            // Prefer conservative CDP semantic scrolling when no desktop coordinates/label are given.
            if !has_target {
                if let Ok(v) = crate::browser::scroll_page(dir, amt) {
                    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                        let changed = v.get("changed").and_then(|x| x.as_bool()).unwrap_or(false);
                        let edge = if v.get("at_bottom").and_then(|x| x.as_bool()).unwrap_or(false) {
                            " (reached bottom)"
                        } else if v.get("at_top").and_then(|x| x.as_bool()).unwrap_or(false) {
                            " (reached top)"
                        } else {
                            ""
                        };
                        return Ok((
                            format!(
                                "Scrolled {dir} {amt} notch(es) via browser DOM{edge} ({}).",
                                if changed { "verified: scroll position changed" } else { "no scroll movement" }
                            ),
                            changed,
                            vec![],
                        ));
                    }
                }
            }
            let (dy, dx) = match dir {
                "up" => (amt, 0),
                "left" => (0, -amt),
                "right" => (0, amt),
                _ => (-amt, 0),
            };
            let target = if args.get("norm_x").is_some() || args.get("x").is_some() {
                Some(resolve_point(args, "norm_x", "norm_y", "x", "y")?)
            } else if let Some(lbl) = args.get("label").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                win::find_control_by_name(lbl).map(|(x, y, _)| (x, y))
            } else {
                None
            };
            let before = crate::screen_perception::capture_active_thumbnail();
            let msg = win::scroll_targeted(dy, dx, target, true)?;
            std::thread::sleep(Duration::from_millis(120));
            let after = crate::screen_perception::capture_active_thumbnail();
            let diff = match (before.as_ref(), after.as_ref()) {
                (Some(b), Some(a)) => crate::screen_perception::thumbnail_diff(b, a),
                _ => 0.0,
            };
            let verified = diff >= 1.0;
            Ok((
                if verified {
                    format!("{msg} (verified: screen diff {diff:.1})")
                } else {
                    format!("{msg} (unverified: no visible screen change — diff {diff:.1}; target pane may not be focused or already at scroll edge)")
                },
                verified,
                vec![],
            ))
        }
        "open_folder" => {
            let raw = args.get("path").and_then(|v| v.as_str()).unwrap_or("").trim();
            if raw.is_empty() {
                Err("open_folder requires non-empty `path`.".to_string())
            } else {
                check_cancelled(cancel)?;
                let resolved = match raw.to_lowercase().as_str() {
                    "downloads" => std::env::var_os("USERPROFILE").map(|p| std::path::PathBuf::from(p).join("Downloads")),
                    "documents" => std::env::var_os("USERPROFILE").map(|p| std::path::PathBuf::from(p).join("Documents")),
                    "desktop" => std::env::var_os("USERPROFILE").map(|p| std::path::PathBuf::from(p).join("Desktop")),
                    "pictures" => std::env::var_os("USERPROFILE").map(|p| std::path::PathBuf::from(p).join("Pictures")),
                    _ => Some(std::path::PathBuf::from(raw)),
                }
                .ok_or_else(|| format!("Could not resolve folder path: {raw}"))?;
                if !resolved.is_dir() {
                    Err(format!("Folder does not exist: {}", resolved.display()))
                } else {
                    std::process::Command::new("explorer.exe")
                        .arg(&resolved)
                        .spawn()
                        .map_err(|e| format!("Failed to open Explorer: {e}"))?;
                    let folder_name = resolved
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| raw.to_string());
                    let appeared = win::wait_for_window(&folder_name, Duration::from_secs(3), cancel)
                        || win::wait_for_window("File Explorer", Duration::from_secs(2), cancel);
                    Ok((
                        format!("Opened folder {} ({}).", resolved.display(), if appeared { "verified: Explorer window appeared" } else { "launch sent" }),
                        appeared,
                        vec![],
                    ))
                }
            }
        }
        "application_search" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
            let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let hits = {
                let mut reg = crate::app_registry::global().lock().unwrap_or_else(|e| e.into_inner());
                reg.search(q, lim)
            };
            let s = serde_json::to_string(&json!({ "ok": true, "query": q, "results": hits })).map_err(|e| e.to_string())?;
            Ok((s, true, vec![]))
        }
        "application_resolve" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
            let res = {
                let mut reg = crate::app_registry::global().lock().unwrap_or_else(|e| e.into_inner());
                reg.resolve(q)
            };
            let ok = res.ok;
            let s = serde_json::to_string(&res).map_err(|e| e.to_string())?;
            if ok || res.ambiguous { Ok((s, ok, vec![])) } else { Err(s) }
        }
        "application_list_running" => {
            let wins = {
                let mut reg = crate::app_registry::global().lock().unwrap_or_else(|e| e.into_inner());
                reg.list_running()
            };
            let s = serde_json::to_string(&json!({ "ok": true, "count": wins.len(), "windows": wins })).map_err(|e| e.to_string())?;
            Ok((s, true, vec![]))
        }
        "get_desktop_sync_state" => {
            let st = crate::desktop_state::sync_now("tool_query");
            let s = serde_json::to_string(&st).map_err(|e| e.to_string())?;
            Ok((s, true, vec![]))
        }
        "inspect_dialog" => {
            let title = args.get("title").and_then(|v| v.as_str());
            #[cfg(windows)]
            {
                let dlgs = win::inspect_dialogs(None, title);
                let s = serde_json::to_string(&json!({ "ok": true, "count": dlgs.len(), "dialogs": dlgs })).map_err(|e| e.to_string())?;
                Ok((s, true, vec![]))
            }
            #[cfg(not(windows))]
            {
                let _ = title;
                Err("Dialog inspection is only supported on Windows.".to_string())
            }
        }
        "dismiss_dialog" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("OK");
            check_cancelled(cancel)?;
            #[cfg(windows)]
            {
                let target_hwnd = if hwnd != 0 {
                    hwnd
                } else if let Some(first) = win::inspect_dialogs(None, None).first() {
                    first.hwnd
                } else {
                    return Err("No open dialog found (may have already been dismissed by the user).".to_string());
                };
                win::click_dialog_button(target_hwnd, button).map(|(msg, ver)| (msg, ver, vec![]))
            }
            #[cfg(not(windows))]
            {
                let _ = (hwnd, button);
                Err("Dialog dismissal is only supported on Windows.".to_string())
            }
        }
        "application_activate" => {
            let app = args.get("app").or_else(|| args.get("title")).and_then(|v| v.as_str()).unwrap_or("").trim();
            if app.is_empty() {
                Err("application_activate requires non-empty `app`.".to_string())
            } else {
                let res = {
                    let mut reg = crate::app_registry::global().lock().unwrap_or_else(|e| e.into_inner());
                    reg.resolve(app)
                };
                if let Some(sel) = res.selected {
                    #[cfg(windows)]
                    {
                        let live = win::list_windows_detailed();
                        let stem = std::path::Path::new(&sel.exe_name).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                        let dlow = sel.display_name.to_lowercase();
                        let matches: Vec<_> = live.into_iter().filter(|w| {
                            (!stem.is_empty() && w.exe_stem == stem)
                                || (!sel.exe_path.is_empty() && w.exe_path.eq_ignore_ascii_case(&sel.exe_path))
                                || (dlow.len() >= 4 && w.title.to_lowercase().contains(&dlow))
                        }).collect();
                        if let Some(pick) = matches.iter().find(|w| w.state != "minimized").or_else(|| matches.first()) {
                            let (title, st, fg_ok) = win::activate_hwnd_preserving_state(pick.hwnd)?;
                            let msg = format!("Activated “{}” ({}, state preserved, fg_ok={fg_ok}).", title, st.as_str());
                            return Ok((msg, true, vec![]));
                        }
                    }
                    Err(format!("{} is installed, but not currently running.", sel.display_name))
                } else if res.ambiguous {
                    Err(res.clarification)
                } else if win::switch_to_window(app) {
                    Ok((format!("Switched focus to “{app}”."), true, vec![]))
                } else {
                    Err(format!("No running window matching “{app}” was found."))
                }
            }
        }
        "application_open" | "open_application" => {
            let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("").trim();
            if app.is_empty() {
                Err("open_application requires non-empty `app`.".to_string())
            } else {
                let open_res = {
                    let mut reg = crate::app_registry::global().lock().unwrap_or_else(|e| e.into_inner());
                    reg.open_app(app, cancel)
                };
                if open_res.ok || open_res.action == "clarify" {
                    let s = serde_json::to_string(&open_res).map_err(|e| e.to_string())?;
                    if open_res.action == "clarify" {
                        Err(s)
                    } else {
                        Ok((s, open_res.verified, vec![]))
                    }
                } else if app.contains(':') || app.contains('\\') || app.contains('/') {
                    // URI schemes (ms-settings:, https://) or explicit paths fall back to shell handler.
                    let mut dummy = |_s: String| {};
                    let res = engine::execute_cancellable(&Action::Open(app.to_string()), cursor_speed, Some(cancel), &mut dummy)?;
                    let appeared = win::wait_for_window(app, Duration::from_secs(3), cancel);
                    Ok((format!("{res} ({}).", if appeared { "verified: window appeared" } else { "launch sent" }), appeared, vec![]))
                } else {
                    Err(serde_json::to_string(&open_res).unwrap_or_else(|_| open_res.message))
                }
            }
        }
        "find_ui_element" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
            if q.is_empty() {
                Err("find_ui_element requires non-empty `query`.".to_string())
            } else {
                let res = crate::agent::target_resolver::resolve_live_target(q);
                let ok = res.ok;
                let s = serde_json::to_string(&res).map_err(|e| e.to_string())?;
                if ok || res.ambiguous { Ok((s, ok, vec![])) } else { Ok((s, false, vec![])) }
            }
        }
        "switch_application" => {
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("");
            if win::switch_to_window(title) {
                Ok((format!("Switched focus to “{title}”."), true, vec![]))
            } else {
                Err(format!("No open window matching “{title}” was found."))
            }
        }
        "list_windows" => {
            let include_hidden = args.get("include_hidden").and_then(|v| v.as_bool()).unwrap_or(false);
            #[cfg(windows)]
            {
                let rows = win::enumerate_top_level_windows(include_hidden);
                let items: Vec<serde_json::Value> = rows
                    .into_iter()
                    .map(|(h, pid, title, exe, vis, iconic, zoomed, owner)| {
                        let st = if !vis { "hidden" } else if iconic { "minimized" } else if zoomed { "maximized" } else { "normal" };
                        serde_json::json!({
                            "hwnd": h as isize, "pid": pid, "exe": exe, "title": title,
                            "state": st, "visible": vis, "iconic": iconic, "zoomed": zoomed, "owner_hwnd": owner
                        })
                    })
                    .collect();
                let s = serde_json::json!({"ok": true, "count": items.len(), "windows": items}).to_string();
                Ok((s, true, vec![]))
            }
            #[cfg(not(windows))]
            {
                let _ = include_hidden;
                Err("list_windows is only available on Windows.".into())
            }
        }
        "inspect_window" | "get_window_state" | "get_window_bounds" => {
            let q = win::WindowMatchQuery {
                hwnd: args.get("hwnd").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as isize),
                pid: args.get("pid").and_then(|v| v.as_u64()).filter(|v| *v != 0).map(|v| v as u32),
                exe: args.get("exe").and_then(|v| v.as_str()).map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                include_hidden: args.get("include_hidden").and_then(|v| v.as_bool()).unwrap_or(true),
            };
            #[cfg(windows)]
            {
                let rep = match win::resolve_window_exact(&q) {
                    Ok(h) => win::inspect_window_state(h as isize),
                    Err(e) => e,
                };
                let ok = rep.ok;
                let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
                if ok { Ok((s, true, vec![])) } else { Err(s) }
            }
            #[cfg(not(windows))]
            {
                let _ = q;
                Err("Window inspection is only available on Windows.".into())
            }
        }
        "focus_window" => {
            check_cancelled(cancel)?;
            let q = win::WindowMatchQuery {
                hwnd: args.get("hwnd").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as isize),
                pid: args.get("pid").and_then(|v| v.as_u64()).filter(|v| *v != 0).map(|v| v as u32),
                exe: args.get("exe").and_then(|v| v.as_str()).map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                include_hidden: false,
            };
            #[cfg(windows)]
            {
                let rep = match win::resolve_window_exact(&q) {
                    Ok(h) => win::focus_window_exact(h as isize),
                    Err(e) => e,
                };
                let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
                if rep.ok { Ok((s, rep.verified, vec![])) } else { Err(s) }
            }
            #[cfg(not(windows))]
            {
                let _ = q;
                Err("focus_window is only available on Windows.".into())
            }
        }
        "wait_for_window" => {
            check_cancelled(cancel)?;
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(5000);
            let q = win::WindowMatchQuery {
                hwnd: args.get("hwnd").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as isize),
                pid: args.get("pid").and_then(|v| v.as_u64()).filter(|v| *v != 0).map(|v| v as u32),
                exe: args.get("exe").and_then(|v| v.as_str()).map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                include_hidden: args.get("include_hidden").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let rep = win::wait_for_window_match(&q, timeout_ms);
            let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
            if rep.ok { Ok((s, rep.verified, vec![])) } else { Err(s) }
        }
        "maximize_window" => {
            check_cancelled(cancel)?;
            let q = win::WindowMatchQuery {
                hwnd: args.get("hwnd").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as isize),
                pid: args.get("pid").and_then(|v| v.as_u64()).filter(|v| *v != 0).map(|v| v as u32),
                exe: args.get("exe").and_then(|v| v.as_str()).map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                include_hidden: false,
            };
            #[cfg(windows)]
            {
                let rep = match win::resolve_window_exact(&q) {
                    Ok(h) => win::maximize_window_exact(h as isize),
                    Err(e) => e,
                };
                let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
                if rep.ok { Ok((s, rep.verified, vec![])) } else { Err(s) }
            }
            #[cfg(not(windows))]
            {
                let _ = q;
                win::maximize_window(args.get("title").and_then(|v| v.as_str())).map(|(msg, ver)| (msg, ver, vec![]))
            }
        }
        "minimize_window" => {
            check_cancelled(cancel)?;
            let q = win::WindowMatchQuery {
                hwnd: args.get("hwnd").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as isize),
                pid: args.get("pid").and_then(|v| v.as_u64()).filter(|v| *v != 0).map(|v| v as u32),
                exe: args.get("exe").and_then(|v| v.as_str()).map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                include_hidden: false,
            };
            #[cfg(windows)]
            {
                let rep = match win::resolve_window_exact(&q) {
                    Ok(h) => win::minimize_window_exact(h as isize),
                    Err(e) => e,
                };
                let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
                if rep.ok { Ok((s, rep.verified, vec![])) } else { Err(s) }
            }
            #[cfg(not(windows))]
            {
                let _ = q;
                win::minimize_window(args.get("title").and_then(|v| v.as_str())).map(|(msg, ver)| (msg, ver, vec![]))
            }
        }
        "restore_window" => {
            check_cancelled(cancel)?;
            let req_fg = args.get("require_foreground").and_then(|v| v.as_bool()).unwrap_or(false);
            let show_hidden = args.get("show_hidden").and_then(|v| v.as_bool()).unwrap_or(false);
            let q = win::WindowMatchQuery {
                hwnd: args.get("hwnd").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as isize),
                pid: args.get("pid").and_then(|v| v.as_u64()).filter(|v| *v != 0).map(|v| v as u32),
                exe: args.get("exe").and_then(|v| v.as_str()).map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                include_hidden: show_hidden,
            };
            #[cfg(windows)]
            {
                let rep = match win::resolve_window_exact(&q) {
                    Ok(h) => win::restore_and_activate_window(h as isize, req_fg, show_hidden),
                    Err(e) => e,
                };
                let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
                if rep.ok { Ok((s, rep.verified, vec![])) } else { Err(s) }
            }
            #[cfg(not(windows))]
            {
                let _ = (q, req_fg, show_hidden);
                win::restore_window(args.get("title").and_then(|v| v.as_str())).map(|(msg, ver)| (msg, ver, vec![]))
            }
        }
        "close_window" => {
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let confirm_all = args.get("confirm_close_all").and_then(|v| v.as_bool()).unwrap_or(true);
            win::close_window_smart(title, confirm_all).map(|(msg, ver)| (msg, ver, vec![]))
        }
        "lookup_procedure" => {
            let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("");
            let ver = args.get("version").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let found = {
                let mut g = crate::procedural::global().lock().unwrap_or_else(|e| e.into_inner());
                g.lookup(app, ver, query)
            };
            let payload = match found {
                Some(p) => serde_json::json!({"ok": true, "found": true, "procedure": p}),
                None => serde_json::json!({"ok": true, "found": false, "note": "No fresh verified procedure cached."}),
            };
            Ok((payload.to_string(), true, vec![]))
        }
        "research_procedure" => {
            let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("");
            let ver = args.get("version").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
            let goal = args.get("goal").or_else(|| args.get("query")).and_then(|v| v.as_str()).unwrap_or("");
            let rep = crate::procedural::research_procedure(app, ver, goal);
            let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
            Ok((s, rep.ok, vec![]))
        }
        "save_procedure" => {
            let steps: Vec<String> = args
                .get("steps")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let p = crate::procedural::Procedure {
                id: String::new(),
                app_id: args.get("app").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                app_version: args.get("version").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from),
                feature: args.get("feature").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                keywords: Vec::new(),
                initial_state: args.get("initial_state").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                steps,
                interaction_methods: vec!["verified_runtime".into()],
                expected_intermediate: Vec::new(),
                expected_final: args.get("expected_final").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                verification_method: args.get("verification_method").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                source_url: args.get("source_url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                source_kind: args.get("source_kind").and_then(|v| v.as_str()).unwrap_or("observed_success").to_string(),
                confidence: args.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.85) as f32,
                verified: args.get("verified").and_then(|v| v.as_bool()).unwrap_or(false),
                verified_at_ms: 0,
                ttl_secs: crate::procedural::DEFAULT_PROCEDURE_TTL_SECS,
                limitations: args.get("limitations").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                use_count: 0,
                fail_count: 0,
            };
            let id = {
                let mut g = crate::procedural::global().lock().unwrap_or_else(|e| e.into_inner());
                g.record_verified(p)?
            };
            Ok((serde_json::json!({"ok": true, "saved": true, "id": id}).to_string(), true, vec![]))
        }
        "snap_window" => {
            let title = args.get("title").and_then(|v| v.as_str());
            let side = args
                .get("side")
                .or_else(|| args.get("position"))
                .and_then(|v| v.as_str())
                .unwrap_or("left");
            let monitor = args.get("monitor").and_then(|v| v.as_u64()).map(|v| v as usize);
            let custom = match (
                args.get("x").and_then(|v| v.as_i64()),
                args.get("y").and_then(|v| v.as_i64()),
                args.get("width").and_then(|v| v.as_i64()),
                args.get("height").and_then(|v| v.as_i64()),
            ) {
                (Some(x), Some(y), Some(w), Some(h)) => Some([x as i32, y as i32, w as i32, h as i32]),
                _ => None,
            };
            check_cancelled(cancel)?;
            #[cfg(windows)]
            {
                let rep = win::snap_window_ex(title, None, side, monitor, custom)?;
                let ver = rep.verified;
                let s = serde_json::to_string(&rep).map_err(|e| e.to_string())?;
                Ok((s, ver, vec![]))
            }
            #[cfg(not(windows))]
            {
                let _ = (monitor, custom);
                win::snap_window(title, side).map(|(msg, ver)| (msg, ver, vec![]))
            }
        }
        "close_application" => {
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let confirm_all = args.get("confirm_close_all").and_then(|v| v.as_bool()).unwrap_or(true);
            win::close_window_smart(title, confirm_all).map(|(msg, ver)| (msg, ver, vec![]))
        }
        "browser_list_accounts" => {
            crate::browser::list_accounts().and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, true, vec![])) } else { Err(s) }
            })
        }
        "browser_select_account" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            crate::browser::select_account(query).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "open_url" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
            if !url.starts_with("http://") && !url.starts_with("https://") {
                Err("open_url only accepts http:// or https:// URLs.".to_string())
            } else {
                let mut dummy = |_s: String| {};
                engine::execute_cancellable(&Action::Open(url.to_string()), cursor_speed, Some(cancel), &mut dummy)
                    .map(|m| (m, true, vec![]))
            }
        }
        "tile_windows" => {
            let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("chrome");
            let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(2).clamp(1, 6) as usize;
            let mut dummy = |_s: String| {};
            engine::execute_cancellable(
                &Action::TileWindows { app: app.to_string(), count },
                cursor_speed,
                Some(cancel),
                &mut dummy,
            )
            .map(|m| (m, true, vec![]))
        }
        "get_weather" => {
            let loc = args.get("location").and_then(|v| v.as_str()).unwrap_or("");
            let offset = args.get("day_offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            info_tools::get_weather(loc, offset).map(|s| (s, true, vec![]))
        }
        "search_web" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            info_tools::search_web_info(q).map(|(s, items)| (s, true, items))
        }
        "fetch_page" => {
            let u = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            info_tools::fetch_page_text(u).map(|s| (security::fence_untrusted_data("webpage", &s), true, vec![]))
        }
        "browser_status" => crate::browser::detect().and_then(|v| {
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
            if ok { Ok((s, true, vec![])) } else { Err(s) }
        }),
        "browser_open_tab" => {
            let u = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            crate::browser::open_tab(u).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_close_tab" => {
            let tid = args.get("tab_id").and_then(|v| v.as_str());
            let url_c = args.get("url_contains").and_then(|v| v.as_str());
            check_cancelled(cancel)?;
            crate::browser::close_tab(tid, url_c).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_find_element" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            crate::browser::find_element(q).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, true, vec![])) } else { Err(s) }
            })
        }
        "browser_select_option" => {
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let val = args.get("value").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            crate::browser::select_option(sel, val).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_toggle_checkbox" => {
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let chk = args.get("checked").and_then(|v| v.as_bool());
            check_cancelled(cancel)?;
            crate::browser::toggle_checkbox(sel, chk).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_extract_content" => crate::browser::extract_content().and_then(|v| {
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
            if ok { Ok((security::fence_untrusted_data("browser_content", &s), true, vec![])) } else { Err(s) }
        }),
        "chess_read_board" => crate::browser::chess_read_board().and_then(|v| {
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            if !ok {
                return Err(serde_json::to_string(&v).unwrap_or_default());
            }
            let fen = v.get("fen").and_then(|x| x.as_str()).unwrap_or("");
            let board = crate::chess::Board::from_fen(fen)?;
            let mut out = v.clone();
            out["status"] = json!(board.status());
            out["legal_moves_count"] = json!(board.legal_moves().len());
            out["obs_rev"] = json!(crate::desktop_state::current_revision());
            Ok((serde_json::to_string(&out).unwrap_or_default(), true, vec![]))
        }),
        "chess_legal_moves" => {
            let fen_opt = call.arguments.get("fen").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
            let fen = if let Some(f) = fen_opt {
                f.to_string()
            } else {
                let v = crate::browser::chess_read_board()?;
                if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
                    return Err(serde_json::to_string(&v).unwrap_or_default());
                }
                v.get("fen").and_then(|x| x.as_str()).unwrap_or("").to_string()
            };
            let board = crate::chess::Board::from_fen(&fen)?;
            let moves: Vec<String> = board.legal_moves().into_iter().map(|m| m.to_uci()).collect();
            let payload = json!({
                "ok": true,
                "fen": board.to_fen(),
                "turn": if board.side_to_move == crate::chess::Color::White { "white" } else { "black" },
                "status": board.status(),
                "legal_moves": moves,
            });
            Ok((payload.to_string(), true, vec![]))
        },
        "chess_make_move" => {
            let uci = call.arguments.get("move").or_else(|| call.arguments.get("uci")).and_then(|v| v.as_str()).unwrap_or("").trim().to_lowercase();
            let expected_fen = call.arguments.get("expected_fen").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
            let live_before = crate::browser::chess_read_board()?;
            if live_before.get("ok").and_then(|x| x.as_bool()) != Some(true) {
                return Err(serde_json::to_string(&live_before).unwrap_or_default());
            }
            let cur_fen = live_before.get("fen").and_then(|x| x.as_str()).unwrap_or("");
            let board = crate::chess::Board::from_fen(cur_fen)?;
            if let Some(exp) = expected_fen {
                let exp_b = crate::chess::Board::from_fen(exp)?;
                board.reconcile_with_observed_placement(&exp_b.placement_fen())?;
            }
            // Validate strictly via FIDE rules engine BEFORE touching browser!
            let expected_after = board.apply_uci(&uci)?;
            let mv = crate::chess::ChessMove::from_uci(&uci).ok_or_else(|| format!("Bad move: {uci}"))?;
            let from_sq = crate::chess::square_name(mv.from);
            let to_sq = crate::chess::square_name(mv.to);
            let promo = mv.promotion.map(|p| match p {
                crate::chess::PieceKind::Queen => "q",
                crate::chess::PieceKind::Rook => "r",
                crate::chess::PieceKind::Bishop => "b",
                crate::chess::PieceKind::Knight => "n",
                _ => "q",
            });
            let after_dom = crate::browser::chess_make_move(&from_sq, &to_sq, promo)?;
            let got_placement = after_dom.get("placement").and_then(|x| x.as_str()).unwrap_or("");
            let verified = got_placement == expected_after.placement_fen();
            let payload = json!({
                "ok": verified,
                "verified": verified,
                "move": uci,
                "fen_before": board.to_fen(),
                "expected_placement": expected_after.placement_fen(),
                "observed_placement": got_placement,
                "turn_after": after_dom.get("turn"),
                "status_after": expected_after.status(),
            });
            if verified {
                Ok((payload.to_string(), true, vec![]))
            } else {
                Err(format!("Move '{uci}' was not accepted/reflected by board DOM: {payload}"))
            }
        },
        "browser_drag_drop" => {
            let src = args.get("source_selector").and_then(|v| v.as_str()).unwrap_or("");
            let dst = args.get("dest_selector").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            crate::browser::drag_drop(src, dst).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_upload_file" => {
            let fp = args.get("file_path").and_then(|v| v.as_str()).unwrap_or("");
            let sel = args.get("selector").and_then(|v| v.as_str());
            if fp.trim().is_empty() {
                Err("browser_upload_file requires `file_path`.".to_string())
            } else {
                check_cancelled(cancel)?;
                crate::browser::upload_file(fp, sel).and_then(|v| {
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                    let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                    if ok { Ok((s, ver, vec![])) } else { Err(s) }
                })
            }
        }
        "upload_file_dialog" => {
            let fp = args.get("file_path").and_then(|v| v.as_str()).unwrap_or("");
            if fp.trim().is_empty() {
                Err("upload_file_dialog requires `file_path`.".to_string())
            } else {
                check_cancelled(cancel)?;
                crate::uia_worker::fill_file_dialog(fp).and_then(|v| {
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                    let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                    if ok { Ok((s, ver, vec![])) } else { Err(s) }
                })
            }
        }
        "scroll_to_element" => {
            let sel = args.get("selector").and_then(|v| v.as_str());
            let txt = args.get("text").and_then(|v| v.as_str());
            check_cancelled(cancel)?;
            crate::browser::scroll_to_element(sel, txt).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "browser_element_state" => {
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            crate::browser::element_state(sel).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, true, vec![])) } else { Err(s) }
            })
        }
        "get_desktop_context" => {
            let active = win::foreground_window_title();
            let bounds = win::foreground_window_rect()
                .map(|(h, l, t, r, b)| json!({"hwnd": h, "left": l, "top": t, "right": r, "bottom": b}))
                .unwrap_or(Value::Null);
            let mon = crate::screen_perception::active_monitor()
                .map(|m| json!({"index": m.index, "x": m.x, "y": m.y, "w": m.width, "h": m.height, "dpi": m.dpi_scale}))
                .unwrap_or(Value::Null);
            let wins: Vec<String> = win::list_open_windows().into_iter().take(10).map(|(_, t)| t).collect();
            let tabs = crate::browser::detect().ok().and_then(|v| v.get("tabs").cloned()).unwrap_or_else(|| json!([]));
            let ctx_json = json!({
                "active_window": active,
                "active_bounds": bounds,
                "monitor": mon,
                "open_windows": wins,
                "cdp_tabs": tabs,
                "unchanged_streak": crate::agent::controller::global().unchanged_streak(),
            });
            Ok((serde_json::to_string(&ctx_json).unwrap_or_default(), true, wins))
        }
        "run_batch" => {
            let steps = args.get("steps").and_then(|v| v.as_array()).ok_or_else(|| "run_batch requires `steps` array.".to_string())?;
            if steps.is_empty() || steps.len() > 10 {
                return Err("run_batch accepts 1 to 10 steps.".to_string());
            }
            let mut summary: Vec<String> = Vec::new();
            let mut all_ok = true;
            let mut all_verified = true;
            for (idx, item) in steps.iter().enumerate() {
                check_cancelled(cancel)?;
                let sub_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                if sub_name.is_empty() || sub_name == "run_batch" {
                    all_ok = false;
                    all_verified = false;
                    summary.push(format!("#{}: invalid nested/empty tool `{sub_name}`", idx + 1));
                    break;
                }
                let sub_args = item.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let sub_call = ToolCall {
                    id: format!("{}_b{}", call.id, idx + 1),
                    name: sub_name.to_string(),
                    arguments: sub_args,
                };
                if !allow_risky && permission_for_tool(&sub_call) == PermissionLevel::ConfirmRequired {
                    all_ok = false;
                    all_verified = false;
                    summary.push(format!("#{} {sub_name}: AWAITING_CONFIRMATION", idx + 1));
                    break;
                }
                let r = execute_tool_with_opts(
                    &sub_call,
                    cursor_speed,
                    typing_mode,
                    typing_delay_ms,
                    scroll_default_notches,
                    cancel,
                    allow_risky,
                );
                summary.push(format!(
                    "#{} {sub_name} [ok={} ver={} {}ms]: {}",
                    idx + 1,
                    r.ok,
                    r.verified,
                    r.elapsed_ms,
                    r.output.chars().take(120).collect::<String>()
                ));
                if !r.ok {
                    all_ok = false;
                    all_verified = false;
                    break;
                }
                if !r.verified {
                    all_verified = false;
                }
            }
            Ok((summary.join("\n"), all_ok && all_verified, summary))
        }
        "browser_navigate" => {
            let u = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            crate::browser::navigate(u).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_inspect" => crate::browser::inspect().and_then(|v| {
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
            if ok { Ok((security::fence_untrusted_data("browser_dom", &s), true, vec![])) } else { Err(s) }
        }),
        "browser_inspect_form" => crate::browser::inspect_form().and_then(|v| {
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
            if ok { Ok((security::fence_untrusted_data("browser_form", &s), true, vec![])) } else { Err(s) }
        }),
        "browser_fill_form" => {
            let fields = args.get("fields").cloned().unwrap_or_else(|| json!([]));
            check_cancelled(cancel)?;
            crate::browser::fill_form(fields).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_click" => {
            let sel = args.get("selector").and_then(|v| v.as_str());
            let txt = args.get("text").and_then(|v| v.as_str());
            check_cancelled(cancel)?;
            crate::browser::click(sel, txt).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "browser_fill" => {
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let val = args.get("value").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            crate::browser::fill(sel, val).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let verified = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, verified, vec![])) } else { Err(s) }
            })
        }
        "get_current_time" => {
            let mut dummy = |_s: String| {};
            engine::execute(&Action::Time, cursor_speed, &mut dummy).map(|s| (s, true, vec![]))
        }
        "list_directory" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            info_tools::list_directory(p).map(|(s, items)| (s, true, items))
        }
        "search_files" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            info_tools::search_files(p, q).map(|(s, items)| (s, true, items))
        }
        "read_file" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            info_tools::read_file_preview(p).map(|s| (security::fence_untrusted_data("local_file", &s), true, vec![]))
        }
        "get_file_metadata" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            info_tools::get_file_metadata(p).map(|s| (s, true, vec![]))
        }
        "create_folder" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            info_tools::create_folder(p).map(|(s, v)| (s, v, vec![]))
        }
        "copy_file" => {
            let src = args.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let dst = args.get("destination").and_then(|v| v.as_str()).unwrap_or("");
            let ov = args.get("overwrite").and_then(|v| v.as_bool()).unwrap_or(false);
            check_cancelled(cancel)?;
            info_tools::copy_file(src, dst, ov).map(|(s, v)| (s, v, vec![]))
        }
        "move_file" => {
            let src = args.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let dst = args.get("destination").and_then(|v| v.as_str()).unwrap_or("");
            let ov = args.get("overwrite").and_then(|v| v.as_bool()).unwrap_or(false);
            check_cancelled(cancel)?;
            info_tools::move_file(src, dst, ov).map(|(s, v)| (s, v, vec![]))
        }
        "rename_file" => {
            let src = args.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let nn = args.get("new_name").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            info_tools::rename_file(src, nn).map(|(s, v)| (s, v, vec![]))
        }
        "open_file" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            check_cancelled(cancel)?;
            info_tools::open_file(p).map(|(s, v)| (s, v, vec![]))
        }
        "show_desktop" => {
            check_cancelled(cancel)?;
            win::show_desktop_preserving_skydesk().map(|(s, v)| (s, v, vec![]))
        }
        "delete_file" => {
            let p = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let permanent = args.get("permanent").and_then(|v| v.as_bool()).unwrap_or(false);
            check_cancelled(cancel)?;
            info_tools::delete_file_safe(p, permanent).map(|(s, v)| (s, v, vec![]))
        }
        "query_recycle_bin" => {
            let (items, bytes) = info_tools::query_recycle_bin()?;
            let out = serde_json::json!({
                "items": items,
                "bytes": bytes,
                "empty": items == 0,
                "source": "SHQueryRecycleBinW"
            }).to_string();
            Ok((out, true, vec![]))
        }
        "empty_recycle_bin" => {
            check_cancelled(cancel)?;
            info_tools::empty_recycle_bin().map(|(s, v)| (s, v, vec![]))
        }
        "set_timer" => {
            let secs = args
                .get("seconds")
                .and_then(|v| v.as_u64())
                .or_else(|| args.get("duration_secs").and_then(|v| v.as_u64()))
                .or_else(|| args.get("duration").and_then(|v| v.as_str()).and_then(crate::timer::parse_duration_secs));
            let Some(dur) = secs else {
                return Err("set_timer requires a valid duration (e.g. `duration`: \"5 minutes\" or `seconds`: 300).".to_string());
            };
            let label = args.get("label").and_then(|v| v.as_str());
            let rec = crate::timer::start_timer(dur, label)?;
            let out = serde_json::to_string(&rec).map_err(|e| e.to_string())?;
            Ok((out, rec.state == crate::timer::TimerState::Running, vec![]))
        }
        "pause_timer" => {
            let id = args.get("id").and_then(|v| v.as_u64());
            let rec = crate::timer::pause_timer(id)?;
            let out = serde_json::to_string(&rec).map_err(|e| e.to_string())?;
            Ok((out, rec.state == crate::timer::TimerState::Paused, vec![]))
        }
        "resume_timer" => {
            let id = args.get("id").and_then(|v| v.as_u64());
            let rec = crate::timer::resume_timer(id)?;
            let out = serde_json::to_string(&rec).map_err(|e| e.to_string())?;
            Ok((out, rec.state == crate::timer::TimerState::Running, vec![]))
        }
        "cancel_timer" => {
            let id = args.get("id").and_then(|v| v.as_u64());
            let rec = crate::timer::cancel_timer(id)?;
            let out = serde_json::to_string(&rec).map_err(|e| e.to_string())?;
            Ok((out, rec.state == crate::timer::TimerState::Cancelled, vec![]))
        }
        "get_timer_status" => {
            let list = crate::timer::list_timers();
            let out = serde_json::json!({
                "active_count": list.len(),
                "summary": crate::timer::status_summary(),
                "timers": list,
            }).to_string();
            Ok((out, true, vec![]))
        }
        "understand_app" => {
            let max_u = args.get("max_uia").and_then(|v| v.as_u64()).unwrap_or(40) as usize;
            let snap = crate::app_understanding::inspect_active_app(max_u);
            let out = serde_json::to_string(&snap).map_err(|e| e.to_string())?;
            Ok((out, snap.confidence >= 0.5, vec![]))
        }
        "uia_find_and_reveal" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let max_s = args.get("max_scrolls").and_then(|v| v.as_i64()).unwrap_or(6) as i32;
            check_cancelled(cancel)?;
            crate::uia_worker::find_and_reveal(q, max_s).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_scroll_containers" => {
            crate::uia_worker::list_scroll_containers().and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, true, vec![])) } else { Err(s) }
            })
        }
        "uia_scroll_container" => {
            let tid = args.get("target_id").and_then(|v| v.as_i64()).unwrap_or(1);
            let dir = args.get("direction").and_then(|v| v.as_str()).unwrap_or("down");
            let amt = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
            check_cancelled(cancel)?;
            crate::uia_worker::scroll_container(tid, dir, amt).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        "uia_inspect_hierarchy" => {
            let max_n = args.get("max_nodes").and_then(|v| v.as_u64()).unwrap_or(80) as usize;
            crate::uia_worker::inspect_hierarchy(max_n).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, true, vec![])) } else { Err(s) }
            })
        }
        "uia_act_in_context" => {
            let ctx = args.get("context").and_then(|v| v.as_str()).unwrap_or("");
            let tgt = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            let act = args.get("action").and_then(|v| v.as_str()).unwrap_or("invoke");
            let max_s = args.get("max_scrolls").and_then(|v| v.as_i64()).unwrap_or(8) as i32;
            check_cancelled(cancel)?;
            crate::uia_worker::act_in_context(ctx, tgt, act, max_s).and_then(|v| {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let ver = v.get("verified").and_then(|x| x.as_bool()).unwrap_or(false);
                let s = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                if ok { Ok((s, ver, vec![])) } else { Err(s) }
            })
        }
        other => Err(format!("Unknown tool `{other}`.")),
    })();

    match outcome {
        Ok((output, verified, items)) => ToolResult {
            call_id: call.id.clone(),
            name: call.name.clone(),
            execution_id: 0,
            executed: true,
            observed: verified,
            verification_state: if verified { "verified" } else { "unverified" }.to_string(),
            ok: true,
            verified,
            tier: tier.as_str().to_string(),
            moved_physical_cursor: tier.moves_physical_cursor(),
            observation_id: crate::screen_perception::last_observation_id(),
            output,
            items,
            elapsed_ms: start.elapsed().as_millis() as u64,
        },
        Err(msg) => {
            let enriched = if let Some(hint) = crate::agent::capabilities::suggest_fallback(&call.name, &msg) {
                format!("{msg}\n[Recovery hint]: {hint}")
            } else {
                msg
            };
            fail(enriched)
        }
    }
}

/// Parses an AI agent turn response supporting both `{tool_call:{...}}` and `{final_reply:"..."}`
/// (plus backwards compatibility with legacy `{"reply":"...","command":"..."}`).
#[derive(Debug, Clone, Deserialize)]
pub struct AgentDecision {
    #[serde(default)]
    pub thought: String,
    #[serde(default)]
    pub tool_call: Option<RawToolCall>,
    #[serde(default)]
    pub final_reply: String,
    #[serde(default)]
    pub reply: String,
    #[serde(default)]
    pub command: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawToolCall {
    pub name: String,
    #[serde(default = "empty_obj")]
    pub arguments: Value,
}

fn empty_obj() -> Value {
    json!({})
}

pub fn parse_agent_decision(raw: &str) -> AgentDecision {
    let trimmed = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(d) = serde_json::from_str::<AgentDecision>(trimmed) {
        return d;
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start < end {
            if let Ok(d) = serde_json::from_str::<AgentDecision>(&trimmed[start..=end]) {
                return d;
            }
        }
    }
    AgentDecision {
        thought: String::new(),
        tool_call: None,
        final_reply: trimmed.to_string(),
        reply: String::new(),
        command: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_tool_call_and_final_reply() {
        let d = parse_agent_decision(
            r#"{"thought":"Need forecast","tool_call":{"name":"get_weather","arguments":{"location":"Mangaluru","day_offset":1}},"final_reply":""}"#,
        );
        let tc = d.tool_call.unwrap();
        assert_eq!(tc.name, "get_weather");
        assert_eq!(tc.arguments["location"], "Mangaluru");
        assert_eq!(tc.arguments["day_offset"], 1);

        let d2 = parse_agent_decision(r#"{"thought":"","tool_call":null,"final_reply":"Tomorrow is 29°C."}"#);
        assert!(d2.tool_call.is_none());
        assert_eq!(d2.final_reply, "Tomorrow is 29°C.");
    }

    #[test]
    fn rejects_invalid_tool_and_requires_confirmation_for_force_close() {
        let cancel = AtomicBool::new(false);
        let bad = ToolCall { id: "1".into(), name: "rm_rf".into(), arguments: json!({}) };
        let res = execute_tool(&bad, "balanced", &cancel, false);
        assert!(!res.ok);
        assert!(!res.verified);

        // Ordinary WM_CLOSE is LowRisk (no nagging loop!); force=true requires confirmation.
        let ordinary_close = ToolCall {
            id: "2".into(),
            name: "close_application".into(),
            arguments: json!({"title": "notepad"}),
        };
        assert_eq!(permission_for_tool(&ordinary_close), PermissionLevel::LowRisk);

        let force_close = ToolCall {
            id: "3".into(),
            name: "close_application".into(),
            arguments: json!({"title": "notepad", "force": true}),
        };
        assert_eq!(permission_for_tool(&force_close), PermissionLevel::ConfirmRequired);
        let res2 = execute_tool(&force_close, "balanced", &cancel, false);
        assert!(!res2.ok);
        assert!(res2.output.contains("AWAITING_CONFIRMATION"));
    }

    #[test]
    fn respects_cancel_token_immediately() {
        let cancel = AtomicBool::new(true);
        let call = ToolCall { id: "3".into(), name: "get_current_time".into(), arguments: json!({}) };
        let res = execute_tool(&call, "balanced", &cancel, false);
        assert!(!res.ok);
        assert!(res.output.contains("Cancelled"));
    }

    #[test]
    fn classifies_post_action_observation_needs() {
        assert!(needs_post_action_observation("click"));
        assert!(needs_post_action_observation("scroll"));
        assert!(needs_post_action_observation("open_folder"));
        assert!(needs_post_action_observation("maximize_window"));
        assert!(needs_post_action_observation("browser_upload_file"));
        assert!(!needs_post_action_observation("get_current_time"));
    }

    #[test]
    fn run_batch_executes_local_steps_and_enforces_inner_permissions() {
        let cancel = AtomicBool::new(false);
        let batch = ToolCall {
            id: "b1".into(),
            name: "run_batch".into(),
            arguments: json!({
                "steps": [
                    {"name": "get_current_time", "arguments": {}},
                    {"name": "get_active_window", "arguments": {}}
                ]
            }),
        };
        let res = execute_tool(&batch, "balanced", &cancel, false);
        assert!(res.ok && res.verified, "batch failed: {}", res.output);
        assert_eq!(res.items.len(), 2);

        // Risky inner action escalates the whole batch to ConfirmRequired!
        let risky_batch = ToolCall {
            id: "b2".into(),
            name: "run_batch".into(),
            arguments: json!({
                "steps": [
                    {"name": "get_current_time", "arguments": {}},
                    {"name": "close_application", "arguments": {"title": "notepad", "force": true}}
                ]
            }),
        };
        assert_eq!(permission_for_tool(&risky_batch), PermissionLevel::ConfirmRequired);
    }
}
