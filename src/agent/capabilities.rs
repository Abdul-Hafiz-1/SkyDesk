//! Tool Intelligence & Application-Aware Capability Registry for SkyDesk 3.0.
//!
//! Maps real, implemented capabilities (no fictional tools!) to:
//! - Application domains (`Browser`, `Filesystem`, `WindowsUia`, `WindowMgmt`, `Visual`, `Info`)
//! - Preconditions, verification methods, risk/approval flags, and ordered fallback chains
//! - Live application-context classification (`detect_app_context`)
//! - Intelligent recovery advisor (`suggest_fallback`) when a chosen method fails.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppKind {
    Browser,
    FileManager,
    Editor,
    Dialog,
    Terminal,
    Unknown,
}

impl AppKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::FileManager => "file_manager",
            Self::Editor => "editor",
            Self::Dialog => "dialog",
            Self::Terminal => "terminal",
            Self::Unknown => "unknown",
        }
    }

    pub fn preferred_strategy(self) -> &'static str {
        match self {
            Self::Browser => "CDP DOM semantics (`browser_*`) -> UIA -> keyboard -> vision",
            Self::FileManager => "Direct filesystem tools (`copy_file`/`move_file`/`rename_file`/`create_folder`) -> `open_folder`",
            Self::Dialog => "Native UIA dialog tools (`upload_file_dialog`, `uia_*`) -> keyboard",
            Self::Editor => "UIA `ValuePattern` / natural keyboard typing (`type_text`) -> clipboard fallback",
            Self::Terminal => "Natural keyboard typing (`type_text`) -> `press_keys` (confirm destructive cmds)",
            Self::Unknown => "Inspect (`uia_snapshot` / `get_desktop_context`) -> UIA -> controlled visual coordinates",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityDomain {
    Browser,
    Filesystem,
    WindowsUia,
    WindowMgmt,
    Visual,
    Info,
    Planning,
}

#[derive(Debug, Clone, Serialize)]
pub struct Capability {
    pub name: &'static str,
    pub domain: CapabilityDomain,
    pub purpose: &'static str,
    pub semantic: bool,
    pub mutating: bool,
    pub requires_confirm_possible: bool,
    pub verification: &'static str,
    pub fallbacks: &'static [&'static str],
}

/// Central registry reflecting ONLY real, verified SkyDesk capabilities.
pub const CAPABILITIES: &[Capability] = &[
    // --- Browser (CDP Tier 1) ---
    Capability {
        name: "browser_open_tab",
        domain: CapabilityDomain::Browser,
        purpose: "Open exactly one new http/https tab after checking existing tabs for duplicates.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "tab count +1 and tab id present (or already_open=true)",
        fallbacks: &["open_url"],
    },
    Capability {
        name: "browser_close_tab",
        domain: CapabilityDomain::Browser,
        purpose: "Close a matching CDP browser tab and verify it was removed.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "tab id absent from /json/list",
        fallbacks: &["close_application"],
    },
    Capability {
        name: "browser_navigate",
        domain: CapabilityDomain::Browser,
        purpose: "Navigate active CDP tab to URL and wait for load event.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "Page.loadEventFired + location.href",
        fallbacks: &["browser_open_tab", "open_url"],
    },
    Capability {
        name: "browser_find_element",
        domain: CapabilityDomain::Browser,
        purpose: "Find DOM element by accessible name, label, role, placeholder, or text.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "selector, role, visibility & occlusion returned",
        fallbacks: &["browser_inspect", "uia_snapshot"],
    },
    Capability {
        name: "browser_select_option",
        domain: CapabilityDomain::Browser,
        purpose: "Select dropdown option by value or visible label with readback.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "select.value matches chosen option",
        fallbacks: &["browser_fill_form", "uia_select"],
    },
    Capability {
        name: "browser_toggle_checkbox",
        domain: CapabilityDomain::Browser,
        purpose: "Set checkbox to explicit true/false or toggle with readback.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "el.checked matches target bool",
        fallbacks: &["browser_fill_form", "uia_toggle"],
    },
    Capability {
        name: "browser_fill_form",
        domain: CapabilityDomain::Browser,
        purpose: "Batch-fill multiple inputs/selects/checkboxes/radios and verify readback + conditional fields.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "per-field readback + HTML5 validation errors",
        fallbacks: &["browser_fill", "type_text"],
    },
    Capability {
        name: "browser_upload_file",
        domain: CapabilityDomain::Browser,
        purpose: "Upload local file via CDP DOM.setFileInputFiles (works on hidden file inputs).",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "input.files[0].name matches + page text check",
        fallbacks: &["upload_file_dialog"],
    },
    Capability {
        name: "scroll_to_element",
        domain: CapabilityDomain::Browser,
        purpose: "Scroll DOM until target selector/text enters viewport; no-ops if already visible.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "in_viewport=true + occlusion check",
        fallbacks: &["scroll"],
    },
    Capability {
        name: "browser_extract_content",
        domain: CapabilityDomain::Browser,
        purpose: "Extract clean readable title, URL, headings, links, and body text via CDP.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "non-empty DOM snapshot",
        fallbacks: &["fetch_page", "browser_inspect"],
    },
    Capability {
        name: "adjust_numeric",
        domain: CapabilityDomain::Browser,
        purpose: "Set/adjust browser number input cleanly with min/max clamp and direction check.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "after == target and direction matches",
        fallbacks: &["uia_set_range_value", "browser_fill"],
    },
    // --- Direct Filesystem ---
    Capability {
        name: "search_files",
        domain: CapabilityDomain::Filesystem,
        purpose: "Search local user directory by filename substring (blocks credential paths).",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "matching absolute paths returned",
        fallbacks: &["list_directory"],
    },
    Capability {
        name: "get_file_metadata",
        domain: CapabilityDomain::Filesystem,
        purpose: "Inspect file size, extension, modified timestamp, directory flag, and read-only status.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "OS metadata read succeeded",
        fallbacks: &["list_directory"],
    },
    Capability {
        name: "create_folder",
        domain: CapabilityDomain::Filesystem,
        purpose: "Create directory directly via filesystem API (no Explorer drag).",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "path.is_dir() confirmed",
        fallbacks: &[],
    },
    Capability {
        name: "copy_file",
        domain: CapabilityDomain::Filesystem,
        purpose: "Copy a safe user file without overwriting existing targets unless overwrite=true.",
        semantic: true, mutating: true, requires_confirm_possible: true,
        verification: "destination exists with matching byte size",
        fallbacks: &[],
    },
    Capability {
        name: "move_file",
        domain: CapabilityDomain::Filesystem,
        purpose: "Move a safe user file (copy+verify+remove on cross-volume), refuses overwrite by default.",
        semantic: true, mutating: true, requires_confirm_possible: true,
        verification: "destination exists and source removed",
        fallbacks: &["copy_file"],
    },
    Capability {
        name: "rename_file",
        domain: CapabilityDomain::Filesystem,
        purpose: "Rename a file or folder in place with overwrite protection.",
        semantic: true, mutating: true, requires_confirm_possible: true,
        verification: "new name exists and old name removed",
        fallbacks: &["move_file"],
    },
    Capability {
        name: "open_file",
        domain: CapabilityDomain::Filesystem,
        purpose: "Open a safe user document/image/media file with Windows default handler.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "ShellExecute/start dispatched",
        fallbacks: &["open_application"],
    },
    // --- Native Windows UI Automation ---
    Capability {
        name: "uia_snapshot",
        domain: CapabilityDomain::WindowsUia,
        purpose: "Enumerate interactive UIA controls with handle, role, name, and bounds.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "element list returned from active HWND",
        fallbacks: &["get_desktop_context"],
    },
    Capability {
        name: "upload_file_dialog",
        domain: CapabilityDomain::WindowsUia,
        purpose: "Select and confirm a file inside an open native Windows #32770 file dialog.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "dialog closed confirmed",
        fallbacks: &["type_text"],
    },
    Capability {
        name: "uia_set_range_value",
        domain: CapabilityDomain::WindowsUia,
        purpose: "Set native slider/spinner value via UIA RangeValuePattern.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "CurrentValue readback matches target",
        fallbacks: &["adjust_numeric"],
    },
    // --- Window Management ---
    Capability {
        name: "maximize_window",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "Deterministically maximize active or matching window via ShowWindow(SW_MAXIMIZE).",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "IsZoomed != 0",
        fallbacks: &[],
    },
    Capability {
        name: "minimize_window",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "Deterministically minimize active or matching window via ShowWindow(SW_MINIMIZE).",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "IsIconic != 0",
        fallbacks: &[],
    },
    Capability {
        name: "snap_window",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "Snap window to top-left/top-right/bottom-left/bottom-right/left/right/top/bottom/center/maximize/custom using DWM-compensated monitor work-area bounds.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "DWMWA_EXTENDED_FRAME_BOUNDS measured against target rect",
        fallbacks: &[],
    },
    Capability {
        name: "application_resolve",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "Multi-stage app resolver (exact/normalized/fuzzy/semantic/disambiguation) across Start Menu, Registry, Store apps, and running windows.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "confidence score + candidate list returned",
        fallbacks: &["application_search"],
    },
    Capability {
        name: "application_open",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "Resolve any app by natural name, activate preserving state if running, else launch via exe/shortcut/UWP AppID and verify window.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "existing or new usable HWND verified",
        fallbacks: &["application_resolve", "open_application"],
    },
    Capability {
        name: "application_list_running",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "List usable running top-level windows with PID, HWND, exe stem, monitor, DPI, state, and rect.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "live EnumWindows snapshot",
        fallbacks: &["get_open_windows"],
    },
    Capability {
        name: "inspect_dialog",
        domain: CapabilityDomain::WindowsUia,
        purpose: "Read real open Win32/error dialogs, visible body text, and verified button labels (prevents UI hallucination).",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "live EnumWindows/EnumChildWindows snapshot",
        fallbacks: &["uia_snapshot"],
    },
    Capability {
        name: "dismiss_dialog",
        domain: CapabilityDomain::WindowsUia,
        purpose: "Click a verified existing button on an open native dialog via BM_CLICK and verify the dialog closed.",
        semantic: true, mutating: true, requires_confirm_possible: false,
        verification: "dialog HWND no longer visible",
        fallbacks: &["inspect_dialog"],
    },
    Capability {
        name: "get_desktop_sync_state",
        domain: CapabilityDomain::WindowMgmt,
        purpose: "Return authoritative live WinEvent desktop state revision, foreground app, window count, and dialog count.",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "live Win32 state snapshot",
        fallbacks: &["get_desktop_context"],
    },
    Capability {
        name: "find_ui_element",
        domain: CapabilityDomain::WindowsUia,
        purpose: "Adaptive natural-language UI targeting (CDP -> UIA AutomationId/Name/Role/ClassName/Region/Ordinal -> visual fallback).",
        semantic: true, mutating: false, requires_confirm_possible: false,
        verification: "scored element candidate with strategy and confidence",
        fallbacks: &["uia_snapshot", "browser_find_element"],
    },
    // --- Visual Fallback ---
    Capability {
        name: "drag",
        domain: CapabilityDomain::Visual,
        purpose: "Occlusion- and geometry-guarded coordinate drag (last resort when CDP/UIA unavailable).",
        semantic: false, mutating: true, requires_confirm_possible: false,
        verification: "fresh post-action observation required",
        fallbacks: &["browser_drag_drop", "move_file"],
    },
    // --- Batching / Context ---
    Capability {
        name: "run_batch",
        domain: CapabilityDomain::Planning,
        purpose: "Run 1-10 deterministic local steps in one fast round-trip with inner permission checks.",
        semantic: true, mutating: true, requires_confirm_possible: true,
        verification: "all inner steps report ok+verified",
        fallbacks: &[],
    },
];

pub fn lookup(name: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|c| c.name == name)
}

/// Classifies the active application from its window title and optional CDP tab presence.
pub fn classify_app(window_title: &str) -> AppKind {
    let low = window_title.trim().to_lowercase();
    if low.is_empty() {
        return AppKind::Unknown;
    }
    if low == "open"
        || low == "save as"
        || low.contains("select file")
        || low.contains("choose file")
        || low.contains("file upload")
    {
        return AppKind::Dialog;
    }
    if low.contains("microsoft edge")
        || low.contains("google chrome")
        || low.contains("mozilla firefox")
        || low.contains("brave")
        || low.contains("arc")
    {
        return AppKind::Browser;
    }
    if low.contains("file explorer")
        || low.ends_with("downloads")
        || low.ends_with("documents")
        || low.ends_with("desktop")
    {
        return AppKind::FileManager;
    }
    if low.contains("powershell")
        || low.contains("command prompt")
        || low.contains("windows terminal")
        || low.contains("cmd.exe")
        || low.contains("bash")
    {
        return AppKind::Terminal;
    }
    if low.contains("notepad")
        || low.contains("visual studio code")
        || low.contains("word")
        || low.contains("sublime")
    {
        return AppKind::Editor;
    }
    AppKind::Unknown
}

/// Suggests an intelligent alternative strategy when a tool fails (never blindly repeating the same call).
pub fn suggest_fallback(failed_tool: &str, error_msg: &str) -> Option<String> {
    let low = error_msg.to_lowercase();
    if failed_tool == "browser_upload_file" && (low.contains("not found") || low.contains("cdp")) {
        return Some("No HTML file input reachable via CDP. Open the site's upload button and use `upload_file_dialog` instead.".to_string());
    }
    if failed_tool.starts_with("browser_") && (low.contains("no cdp") || low.contains("not reachable") || low.contains("not found")) {
        return Some("CDP unavailable or element missing. Inspect with `uia_snapshot` (semantic) before falling back to coordinates.".to_string());
    }
    if failed_tool == "drag" && (low.contains("covered") || low.contains("occluded")) {
        return Some("Drop target is covered by another window. Bring the target forward with `switch_application`, or use `browser_upload_file` / `move_file`.".to_string());
    }
    if failed_tool == "type_text" && low.contains("focus changed") {
        return Some("Focus moved away unexpectedly. Re-focus the intended app with `switch_application` before retrying `type_text`.".to_string());
    }
    if failed_tool == "adjust_numeric" && low.contains("not found") {
        return Some("Use `uia_snapshot` + `uia_set_range_value` for native Windows counters/sliders.".to_string());
    }
    if let Some(cap) = lookup(failed_tool) {
        if !cap.fallbacks.is_empty() {
            return Some(format!("Try fallback tool(s): {}", cap.fallbacks.join(" -> ")));
        }
    }
    None
}

/// Recommends the best primary tool for a high-level intent + active application context.
pub fn recommend_tool_for_intent(intent: &str, app: AppKind) -> &'static str {
    let low = intent.to_lowercase();
    if low.contains("upload") {
        return if app == AppKind::Dialog {
            "upload_file_dialog"
        } else {
            "browser_upload_file"
        };
    }
    if low.contains("rename") {
        return "rename_file";
    }
    if low.contains("copy file") || (low.contains("copy") && low.contains("folder")) {
        return "copy_file";
    }
    if low.contains("move file") || low.contains("organize") {
        return "move_file";
    }
    if low.contains("create folder") || low.contains("new folder") || low.contains("make folder") {
        return "create_folder";
    }
    if low.contains("maximize") {
        return "maximize_window";
    }
    if low.contains("minimize") {
        return "minimize_window";
    }
    if low.contains("new tab") || low.contains("open tab") {
        return "browser_open_tab";
    }
    if low.contains("close tab") {
        return "browser_close_tab";
    }
    if low.contains("fill") && low.contains("form") {
        return "browser_fill_form";
    }
    if low.contains("scroll to") || low.contains("scroll until") {
        return "scroll_to_element";
    }
    if (low.contains("increase") || low.contains("decrease")) && app == AppKind::Browser {
        return "adjust_numeric";
    }
    if app == AppKind::Browser {
        "browser_find_element"
    } else if app == AppKind::Dialog {
        "upload_file_dialog"
    } else {
        "uia_snapshot"
    }
}

/// Returns a concise, task-oriented tool group instead of dumping every unrelated tool
/// into every single LLM request (reduces prompt tokens and improves tool selection accuracy).
pub fn tool_catalog_for_task(app: AppKind, user_input: &str) -> String {
    let low = user_input.to_lowercase();
    let is_file = low.contains("file")
        || low.contains("folder")
        || low.contains("rename")
        || low.contains("copy ")
        || low.contains("move ")
        || low.contains("organize")
        || app == AppKind::FileManager;
    let is_browser = low.contains("tab")
        || low.contains("website")
        || low.contains("http")
        || low.contains("form")
        || low.contains("upload")
        || low.contains("dropdown")
        || low.contains("checkbox")
        || low.contains("scroll")
        || app == AppKind::Browser;
    let is_info = low.contains("weather") || low.contains("search ") || low.contains("time") || low.contains("date");

    let mut out = String::from(
        "Core JSON format (no markdown fences): {\"thought\":\"...\",\"tool_call\":{\"name\":\"...\",\"arguments\":{...}},\"final_reply\":\"\"}\n\
         When done: {\"thought\":\"\",\"tool_call\":null,\"final_reply\":\"concise honest answer\"}\n\
         Always available: plan_task, update_step, run_batch, get_desktop_context, application_search, application_resolve, application_open, application_list_running, application_activate, find_ui_element, open_application, maximize_window, minimize_window, restore_window, snap_window, close_application, switch_application.\n",
    );
    if is_browser {
        out.push_str(
            "Browser (CDP Tier 1 — prefer over coordinates): browser_status, browser_open_tab, browser_close_tab, browser_navigate, browser_find_element, browser_element_state, browser_click, browser_fill, browser_select_option, browser_toggle_checkbox, browser_fill_form, browser_upload_file, browser_drag_drop, scroll_to_element, browser_extract_content, adjust_numeric.\n",
        );
    }
    if is_file {
        out.push_str(
            "Filesystem (direct API — never drag in Explorer): list_directory, search_files, read_file, get_file_metadata, create_folder, copy_file, move_file, rename_file, open_file, open_folder.\n",
        );
    }
    if is_info {
        out.push_str("Info: get_weather, search_web, fetch_page, get_current_time.\n");
    }
    if !is_browser && !is_file && !is_info || app == AppKind::Dialog || app == AppKind::Editor || app == AppKind::Unknown {
        out.push_str(
            "Windows UIA & Input: uia_snapshot, uia_invoke, uia_set_value, uia_fill_form, uia_set_range_value, uia_toggle, uia_select, upload_file_dialog, type_text, press_keys, click, drag, scroll, verify_screen_change.\n",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_apps_and_recommends_semantic_tools() {
        assert_eq!(classify_app("GitHub - Microsoft Edge"), AppKind::Browser);
        assert_eq!(classify_app("Open"), AppKind::Dialog);
        assert_eq!(classify_app("Downloads - File Explorer"), AppKind::FileManager);
        assert_eq!(classify_app("notes.txt - Notepad"), AppKind::Editor);
        assert_eq!(classify_app("Windows PowerShell"), AppKind::Terminal);

        assert_eq!(recommend_tool_for_intent("upload my screenshot", AppKind::Browser), "browser_upload_file");
        assert_eq!(recommend_tool_for_intent("upload my screenshot", AppKind::Dialog), "upload_file_dialog");
        assert_eq!(recommend_tool_for_intent("rename report.pdf to final.pdf", AppKind::FileManager), "rename_file");
        assert_eq!(recommend_tool_for_intent("move file into Archive", AppKind::FileManager), "move_file");
        assert_eq!(recommend_tool_for_intent("open a new tab", AppKind::Browser), "browser_open_tab");
        assert_eq!(recommend_tool_for_intent("scroll until submit is visible", AppKind::Browser), "scroll_to_element");
        assert_eq!(recommend_tool_for_intent("increase quantity by 5", AppKind::Browser), "adjust_numeric");
    }

    #[test]
    fn provides_intelligent_recovery_fallbacks() {
        let fb = suggest_fallback("browser_upload_file", "File input not found").unwrap();
        assert!(fb.contains("upload_file_dialog"));
        let fb2 = suggest_fallback("drag", "destination is covered by File Explorer").unwrap();
        assert!(fb2.contains("switch_application") || fb2.contains("browser_upload_file"));
        let fb3 = suggest_fallback("type_text", "foreground window focus changed unexpectedly").unwrap();
        assert!(fb3.contains("switch_application"));
    }

    #[test]
    fn capability_registry_has_no_empty_entries() {
        assert!(CAPABILITIES.len() >= 20);
        for c in CAPABILITIES {
            assert!(!c.name.is_empty());
            assert!(!c.purpose.is_empty());
            assert!(!c.verification.is_empty());
        }
    }

    #[test]
    fn dynamic_tool_groups_stay_compact_and_relevant() {
        let full = crate::agent::tools::tool_catalog_prompt();
        let file_cat = tool_catalog_for_task(AppKind::FileManager, "rename report.pdf to final.pdf");
        let browser_cat = tool_catalog_for_task(AppKind::Browser, "fill out this registration form");
        assert!(file_cat.contains("rename_file") && !file_cat.contains("browser_upload_file"));
        assert!(browser_cat.contains("browser_fill_form") && !browser_cat.contains("rename_file"));
        assert!(file_cat.len() < full.len(), "dynamic catalog must be smaller than monolithic full catalog");
        assert!(browser_cat.len() < full.len(), "dynamic catalog must be smaller than monolithic full catalog");
    }
}
