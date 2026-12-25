//! Universal Application Understanding & Adaptive Navigation Method Selector.
//!
//! Combines live Win32 metadata, `DesktopStateManager` freshness, UI Automation elements,
//! and optional CDP browser state into ONE unified representation, and dynamically chooses
//! the most reliable & efficient interaction method (`NativeApi` -> `UiaSemantic` ->
//! `BrowserCdp` -> `Keyboard` -> `CalibratedMouse`) without calling Gemini for every action.

#![allow(dead_code)]

use crate::agent::capabilities::{classify_app, AppKind};
use crate::desktop_state;
use crate::screen_perception;
use crate::uia_worker;
use crate::win;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMethod {
    NativeApi,
    UiaSemantic,
    BrowserCdp,
    Keyboard,
    CalibratedMouse,
}

impl InteractionMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NativeApi => "native_api",
            Self::UiaSemantic => "uia_semantic",
            Self::BrowserCdp => "browser_cdp",
            Self::Keyboard => "keyboard",
            Self::CalibratedMouse => "calibrated_mouse",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MethodDecision {
    pub method: InteractionMethod,
    pub reason: String,
    pub fallback_chain: Vec<InteractionMethod>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppTech {
    Win32,
    WinUi,
    Wpf,
    WinForms,
    Electron,
    Chromium,
    Web,
    Unknown,
}

impl AppTech {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Win32 => "win32",
            Self::WinUi => "winui",
            Self::Wpf => "wpf",
            Self::WinForms => "winforms",
            Self::Electron => "electron",
            Self::Chromium => "chromium",
            Self::Web => "web",
            Self::Unknown => "unknown",
        }
    }
}

/// Classifies real Windows application UI technology from HWND class name, exe stem, and title.
pub fn detect_app_tech(class_name: &str, exe_stem: &str, title: &str) -> AppTech {
    let cls = class_name.to_lowercase();
    let exe = exe_stem.to_lowercase();
    let ttl = title.to_lowercase();
    if matches!(exe.as_str(), "brave" | "chrome" | "msedge" | "vivaldi" | "opera" | "chromium") {
        return AppTech::Chromium;
    }
    if exe.contains("electron")
        || matches!(exe.as_str(), "code" | "antigravity" | "discord" | "slack" | "spotify" | "obsidian" | "cursor")
    {
        return AppTech::Electron;
    }
    if cls.contains("applicationframewindow")
        || cls.contains("windows.ui.core")
        || cls.contains("microsoft.ui.content")
        || cls.contains("winui")
        || matches!(exe.as_str(), "notepad" | "applicationframehost" | "systemsettings" | "windowsterminal")
    {
        return AppTech::WinUi;
    }
    if cls.contains("hwndwrapper") || cls.contains("wpf") {
        return AppTech::Wpf;
    }
    if cls.contains("windowsforms") {
        return AppTech::WinForms;
    }
    if cls.contains("chrome_widgetwin") {
        return if ttl.contains("chrome") || ttl.contains("edge") || ttl.contains("brave") {
            AppTech::Chromium
        } else {
            AppTech::Electron
        };
    }
    if !cls.is_empty() {
        AppTech::Win32
    } else {
        AppTech::Unknown
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AppUnderstandingSnapshot {
    pub app_kind: String,
    pub app_tech: String,
    pub window_class: String,
    pub exe: String,
    pub title: String,
    pub hwnd: isize,
    pub rect: [i32; 4],
    pub monitor_index: usize,
    pub dpi_scale: f32,
    pub state_revision: u64,
    pub geometry_revision: u64,
    pub menu_open: bool,
    pub open_dialogs: usize,
    pub scroll_container_count: usize,
    pub preferred_strategy: String,
    pub uia_element_count: usize,
    pub uia_roles: Vec<String>,
    pub sample_controls: Vec<String>,
    pub cdp_available: bool,
    pub confidence: f32,
}

/// Dynamically picks the most reliable & efficient interaction method for a goal + control type.
pub fn select_best_method(
    goal: &str,
    app_kind: AppKind,
    has_uia_pattern: bool,
    cdp_available: bool,
) -> MethodDecision {
    let low = goal.to_lowercase();

    // Method A: Native OS / SkyDesk APIs (fastest, 100% deterministic, zero coordinate risk)
    if ["timer", "countdown", "window", "maximize", "minimize", "snap", "show desktop", "recycle bin", "volume", "folder", "copy file", "move file", "delete file", "rename file"]
        .iter()
        .any(|k| low.contains(k))
    {
        return MethodDecision {
            method: InteractionMethod::NativeApi,
            reason: "Native API handles this operation deterministically without UI coordinates.".into(),
            fallback_chain: vec![InteractionMethod::UiaSemantic, InteractionMethod::Keyboard, InteractionMethod::CalibratedMouse],
        };
    }

    // Method C: Browser CDP/DOM semantic control for web apps
    if app_kind == AppKind::Browser && cdp_available {
        return MethodDecision {
            method: InteractionMethod::BrowserCdp,
            reason: "Chromium CDP exposes live DOM roles, labels, values, and navigation verification.".into(),
            fallback_chain: vec![InteractionMethod::UiaSemantic, InteractionMethod::Keyboard, InteractionMethod::CalibratedMouse],
        };
    }

    // Method B: UI Automation semantic patterns for native Windows apps
    if has_uia_pattern {
        return MethodDecision {
            method: InteractionMethod::UiaSemantic,
            reason: "Control exposes a native UIA semantic pattern (Invoke/Value/Toggle/RangeValue/ExpandCollapse).".into(),
            fallback_chain: vec![InteractionMethod::Keyboard, InteractionMethod::CalibratedMouse],
        };
    }

    // Method D: Keyboard navigation when semantic patterns are absent
    if ["shortcut", "tab", "enter", "escape", "arrow", "navigate", "select all", "copy", "paste", "undo"]
        .iter()
        .any(|k| low.contains(k))
    {
        return MethodDecision {
            method: InteractionMethod::Keyboard,
            reason: "Keyboard navigation is more reliable and faster than pixel clicking here.".into(),
            fallback_chain: vec![InteractionMethod::CalibratedMouse],
        };
    }

    // Method E: Calibrated virtual-desktop mouse interaction as explicit last resort
    MethodDecision {
        method: InteractionMethod::CalibratedMouse,
        reason: "No native API, CDP, or UIA semantic pattern available; using calibrated physical coordinates with readback verification.".into(),
        fallback_chain: vec![InteractionMethod::Keyboard],
    }
}

/// Builds a unified, multi-source understanding snapshot of the currently active application
/// WITHOUT sending a screenshot to Gemini!
pub fn inspect_active_app(max_uia: usize) -> AppUnderstandingSnapshot {
    let ds = desktop_state::sync_now("understand_app");
    let app_kind = classify_app(&ds.foreground_title);
    let mon = screen_perception::active_monitor();
    let uia_raw = uia_worker::snapshot(max_uia.clamp(10, 60)).ok();

    let mut uia_count = 0usize;
    let mut roles: Vec<String> = Vec::new();
    let mut samples: Vec<String> = Vec::new();
    if let Some(raw) = uia_raw {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(arr) = v.get("elements").and_then(|e| e.as_array()) {
                uia_count = arr.len();
                for el in arr {
                    let role = el.get("role").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if !role.is_empty() && !roles.contains(&role) {
                        roles.push(role.clone());
                    }
                    if samples.len() < 12 {
                        let name = el.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
                        if !name.is_empty() {
                            samples.push(format!("{role}:\"{}\"", name.chars().take(32).collect::<String>()));
                        }
                    }
                }
            }
        }
    }
    roles.sort();
    let cdp_avail = if app_kind == AppKind::Browser {
        crate::browser::detect().ok().and_then(|v| v.get("available").and_then(|x| x.as_bool())).unwrap_or(false)
    } else {
        false
    };
    let confidence = if uia_count > 0 || cdp_avail { 0.92 } else if !ds.foreground_title.is_empty() { 0.65 } else { 0.25 };
    let rect = win::foreground_window_rect()
        .map(|(_, l, t, r, b)| [l, t, r, b])
        .unwrap_or(ds.foreground_rect);
    let win_cls = win::class_name_of_hwnd(ds.foreground_hwnd);
    let tech = detect_app_tech(&win_cls, &ds.foreground_exe, &ds.foreground_title);
    let scroll_count = uia_worker::list_scroll_containers()
        .ok()
        .and_then(|v| v.get("count").and_then(|c| c.as_u64()))
        .unwrap_or(0) as usize;

    AppUnderstandingSnapshot {
        app_kind: app_kind.as_str().to_string(),
        app_tech: tech.as_str().to_string(),
        window_class: win_cls,
        exe: ds.foreground_exe,
        title: ds.foreground_title,
        hwnd: ds.foreground_hwnd,
        rect,
        monitor_index: mon.as_ref().map(|m| m.index).unwrap_or(0),
        dpi_scale: mon.as_ref().map(|m| m.dpi_scale).unwrap_or(1.0),
        state_revision: ds.state_revision,
        geometry_revision: ds.geometry_revision,
        menu_open: ds.menu_open,
        open_dialogs: ds.open_dialog_count,
        scroll_container_count: scroll_count,
        preferred_strategy: app_kind.preferred_strategy().to_string(),
        uia_element_count: uia_count,
        uia_roles: roles,
        sample_controls: samples,
        cdp_available: cdp_avail,
        confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_best_interaction_method_dynamically() {
        assert_eq!(select_best_method("start a timer for 5 minutes", AppKind::Unknown, false, false).method, InteractionMethod::NativeApi);
        assert_eq!(select_best_method("click Submit", AppKind::Browser, false, true).method, InteractionMethod::BrowserCdp);
        assert_eq!(select_best_method("click Save", AppKind::Editor, true, false).method, InteractionMethod::UiaSemantic);
        assert_eq!(select_best_method("press enter", AppKind::Terminal, false, false).method, InteractionMethod::Keyboard);
        assert_eq!(select_best_method("draw on canvas", AppKind::Unknown, false, false).method, InteractionMethod::CalibratedMouse);
        assert_eq!(detect_app_tech("Chrome_WidgetWin_1", "brave", "Brave").as_str(), "chromium");
        assert_eq!(detect_app_tech("Chrome_WidgetWin_1", "antigravity", "Antigravity").as_str(), "electron");
        assert_eq!(detect_app_tech("ApplicationFrameWindow", "applicationframehost", "Clock").as_str(), "winui");
        assert_eq!(detect_app_tech("HwndWrapper[App]", "mywpf", "Tool").as_str(), "wpf");
        assert_eq!(detect_app_tech("WindowsForms10.Window", "legacy", "Form").as_str(), "winforms");
        assert_eq!(detect_app_tech("Notepad", "calc", "Win32 App").as_str(), "win32");
    }
}
