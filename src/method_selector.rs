//! Universal 4-Tier Capability-Based Interaction Method Selector.
//!
//! Deterministic local priority order (NEVER leaves cursor-vs-semantic up to guesswork):
//!   Tier 1 — Direct Application Interface (CDP/DOM, Win32 native API, native URI)
//!   Tier 2 — Windows UI Automation (Value/Invoke/Toggle/Selection/Range/Expand/Scroll/Text)
//!   Tier 3 — Keyboard & Unicode Clipboard Automation
//!   Tier 4 — Physical Cursor (calibrated coordinates, last resort ONLY!)

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionTier {
    Tier1DirectApi = 1,
    Tier2WindowsUia = 2,
    Tier3KeyboardClipboard = 3,
    Tier4PhysicalCursor = 4,
}

impl InteractionTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tier1DirectApi => "tier1_direct_api",
            Self::Tier2WindowsUia => "tier2_windows_uia",
            Self::Tier3KeyboardClipboard => "tier3_keyboard_clipboard",
            Self::Tier4PhysicalCursor => "tier4_physical_cursor",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    FormFill,
    Dropdown,
    Checkbox,
    Radio,
    Slider,
    Menu,
    TextEditor,
    FileDialog,
    WindowManage,
    SystemSetting,
    BrowserNav,
    Scroll,
    DragDrop,
    ButtonInvoke,
}

#[derive(Debug, Clone, Default)]
pub struct TargetCapabilities {
    pub has_cdp: bool,
    pub has_win32_api: bool,
    pub has_uia_pattern: bool,
    pub supports_keyboard: bool,
    pub has_calibrated_bounds: bool,
    pub unsupported_tiers: Vec<InteractionTier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MethodSelection {
    pub tier: InteractionTier,
    pub tool_name: &'static str,
    pub use_bulk: bool,
    pub reason: &'static str,
}

/// Returns the fastest reliable supported tier & tool for a given task and target capabilities.
pub fn select_method(kind: TaskKind, cap: &TargetCapabilities) -> MethodSelection {
    let blocked = |t: InteractionTier| cap.unsupported_tiers.contains(&t);

    match kind {
        TaskKind::FormFill => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection {
                    tier: InteractionTier::Tier1DirectApi,
                    tool_name: "browser_fill_form",
                    use_bulk: true,
                    reason: "Browser CDP semantic batch fill avoids per-field cursor moves and model calls.",
                }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection {
                    tier: InteractionTier::Tier2WindowsUia,
                    tool_name: "uia_fill_form",
                    use_bulk: true,
                    reason: "Native UIA ValuePattern/TogglePattern batch fill avoids per-field cursor moves.",
                }
            } else if cap.supports_keyboard && !blocked(InteractionTier::Tier3KeyboardClipboard) {
                MethodSelection {
                    tier: InteractionTier::Tier3KeyboardClipboard,
                    tool_name: "type_text",
                    use_bulk: false,
                    reason: "Fallback to Tab + keyboard/clipboard when semantic patterns are unavailable.",
                }
            } else {
                MethodSelection {
                    tier: InteractionTier::Tier4PhysicalCursor,
                    tool_name: "click",
                    use_bulk: false,
                    reason: "Physical cursor fallback when no API, UIA, or keyboard path works.",
                }
            }
        }
        TaskKind::WindowManage => MethodSelection {
            tier: InteractionTier::Tier1DirectApi,
            tool_name: "restore_window",
            use_bulk: false,
            reason: "Native Win32 ShowWindowAsync API is deterministic and verified.",
        },
        TaskKind::FileDialog => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "browser_upload_file", use_bulk: false, reason: "DOM.setFileInputFiles avoids dialog mouse juggling." }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "upload_file_dialog", use_bulk: false, reason: "Native #32770 UIA fill & confirm." }
            } else {
                MethodSelection { tier: InteractionTier::Tier3KeyboardClipboard, tool_name: "type_text", use_bulk: false, reason: "Keyboard filename + Enter fallback." }
            }
        }
        TaskKind::Dropdown => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "browser_select_option", use_bulk: false, reason: "CDP semantic dropdown selection." }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "uia_select_dropdown", use_bulk: false, reason: "UIA ExpandCollapse/SelectionItem dropdown." }
            } else if cap.supports_keyboard && !blocked(InteractionTier::Tier3KeyboardClipboard) {
                MethodSelection { tier: InteractionTier::Tier3KeyboardClipboard, tool_name: "press_key", use_bulk: false, reason: "Arrow/Enter keyboard selection." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "click", use_bulk: false, reason: "Calibrated click fallback." }
            }
        }
        TaskKind::Checkbox | TaskKind::Radio => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "browser_toggle_checkbox", use_bulk: false, reason: "State-aware CDP toggle." }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "uia_toggle", use_bulk: false, reason: "State-aware UIA TogglePattern." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "click", use_bulk: false, reason: "Calibrated click fallback." }
            }
        }
        TaskKind::Slider => {
            if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "uia_set_range_value", use_bulk: false, reason: "Exact UIA RangeValuePattern." }
            } else if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "browser_fill", use_bulk: false, reason: "CDP range value setter." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "drag", use_bulk: false, reason: "Calibrated slider drag fallback." }
            }
        }
        TaskKind::Scroll => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "scroll_to_element", use_bulk: false, reason: "CDP scrollIntoView handles nested containers accurately." }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "uia_find_and_reveal", use_bulk: false, reason: "UIA ScrollItemPattern/ScrollPattern reveal." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "scroll", use_bulk: false, reason: "Mouse-wheel scroll fallback." }
            }
        }
        TaskKind::TextEditor => {
            if cap.supports_keyboard && !blocked(InteractionTier::Tier3KeyboardClipboard) {
                MethodSelection { tier: InteractionTier::Tier3KeyboardClipboard, tool_name: "type_text", use_bulk: false, reason: "Atomic Unicode clipboard/SendInput entry with readback." }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "uia_set_value", use_bulk: false, reason: "UIA ValuePattern fallback." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "click", use_bulk: false, reason: "Click focus fallback." }
            }
        }
        TaskKind::BrowserNav => MethodSelection {
            tier: InteractionTier::Tier1DirectApi,
            tool_name: "browser_navigate",
            use_bulk: false,
            reason: "Direct CDP navigation.",
        },
        TaskKind::DragDrop => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "browser_drag_drop", use_bulk: false, reason: "Semantic HTML5 drag/drop." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "drag", use_bulk: false, reason: "Calibrated virtual-desktop drag." }
            }
        }
        TaskKind::SystemSetting | TaskKind::Menu | TaskKind::ButtonInvoke => {
            if cap.has_cdp && !blocked(InteractionTier::Tier1DirectApi) {
                MethodSelection { tier: InteractionTier::Tier1DirectApi, tool_name: "browser_click", use_bulk: false, reason: "Direct DOM click." }
            } else if cap.has_uia_pattern && !blocked(InteractionTier::Tier2WindowsUia) {
                MethodSelection { tier: InteractionTier::Tier2WindowsUia, tool_name: "uia_invoke", use_bulk: false, reason: "Semantic UIA InvokePattern." }
            } else if cap.supports_keyboard && !blocked(InteractionTier::Tier3KeyboardClipboard) {
                MethodSelection { tier: InteractionTier::Tier3KeyboardClipboard, tool_name: "press_key", use_bulk: false, reason: "Keyboard activation fallback." }
            } else {
                MethodSelection { tier: InteractionTier::Tier4PhysicalCursor, tool_name: "click", use_bulk: false, reason: "Calibrated click fallback." }
            }
        }
    }
}

/// Adaptive fallback: given a failed tier, returns the next suitable tier WITHOUT repeating it.
pub fn next_fallback_tier(kind: TaskKind, mut cap: TargetCapabilities, failed: InteractionTier) -> Option<MethodSelection> {
    if !cap.unsupported_tiers.contains(&failed) {
        cap.unsupported_tiers.push(failed);
    }
    if cap.unsupported_tiers.len() >= 4 {
        return None;
    }
    let next = select_method(kind, &cap);
    if next.tier == failed {
        None
    } else {
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_bulk_tier1_then_tier2_then_keyboard_then_cursor() {
        let full = TargetCapabilities { has_cdp: true, has_win32_api: true, has_uia_pattern: true, supports_keyboard: true, has_calibrated_bounds: true, unsupported_tiers: vec![] };
        let s1 = select_method(TaskKind::FormFill, &full);
        assert_eq!(s1.tier, InteractionTier::Tier1DirectApi);
        assert_eq!(s1.tool_name, "browser_fill_form");
        assert!(s1.use_bulk);

        let s2 = next_fallback_tier(TaskKind::FormFill, full.clone(), s1.tier).unwrap();
        assert_eq!(s2.tier, InteractionTier::Tier2WindowsUia);
        assert_eq!(s2.tool_name, "uia_fill_form");
        assert!(s2.use_bulk);

        let mut no_sem = full;
        no_sem.unsupported_tiers = vec![InteractionTier::Tier1DirectApi, InteractionTier::Tier2WindowsUia];
        let s3 = select_method(TaskKind::FormFill, &no_sem);
        assert_eq!(s3.tier, InteractionTier::Tier3KeyboardClipboard);
        assert_eq!(s3.tool_name, "type_text");

        no_sem.unsupported_tiers.push(InteractionTier::Tier3KeyboardClipboard);
        let s4 = select_method(TaskKind::FormFill, &no_sem);
        assert_eq!(s4.tier, InteractionTier::Tier4PhysicalCursor);
    }
}
