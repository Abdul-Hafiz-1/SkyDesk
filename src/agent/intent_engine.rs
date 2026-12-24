//! Execution-First `IntentExecutionEngine` & Structured Failure Recovery.
//!
//! Coordinates progressive intent recognition, confidence-aware immediate dispatch
//! for high-confidence reversible actions, safe preparation before continuing multi-step
//! tasks ("Open Chrome and search for Flutter" -> launch Chrome immediately, continue search),
//! and structured failure categorization for targeted recovery without replaying completed steps.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Incremental Streaming Intent State Machine (zero extra LLM calls!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentCompleteness {
    Empty,
    Partial,
    Actionable,
    Ambiguous,
    Risky,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncrementalIntent {
    pub revision: u64,
    pub raw_transcript: String,
    pub application: Option<String>,
    pub action: Option<String>, // "open_app" | "activate_app" | "snap_window" | "search" | "window_state"
    pub target: Option<String>,
    pub query: Option<String>,
    pub constraints: Vec<String>,
    pub confidence: f32,
    pub completeness: IntentCompleteness,
    /// True once safe early preparation (e.g. resolving/launching app) ran for this revision.
    pub prep_dispatched_for_app: Option<String>,
}

impl Default for IncrementalIntent {
    fn default() -> Self {
        Self {
            revision: 0,
            raw_transcript: String::new(),
            application: None,
            action: None,
            target: None,
            query: None,
            constraints: Vec::new(),
            confidence: 0.0,
            completeness: IntentCompleteness::Empty,
            prep_dispatched_for_app: None,
        }
    }
}

impl IncrementalIntent {
    pub fn reset(&mut self) {
        let rev = self.revision + 1;
        *self = Self { revision: rev, ..Default::default() };
    }

    /// Updates provisional intent state as partial speech fragments arrive.
    /// Returns `Some(app_query)` ONLY when a high-confidence, reversible, safe app launch
    /// becomes ready AND hasn't already been dispatched for this utterance!
    pub fn update_partial(&mut self, full_transcript: &str) -> Option<String> {
        let clean = strip_politeness(full_transcript);
        if clean.is_empty() {
            return None;
        }
        self.revision += 1;
        self.raw_transcript = clean.clone();

        // Never pre-dispatch on destructive/risky language!
        if crate::security::classify_command_risk(&clean) == crate::security::PermissionLevel::ConfirmRequired
            || crate::security::is_consequential_action(&clean)
        {
            self.completeness = IntentCompleteness::Risky;
            self.confidence = 0.0;
            return None;
        }

        let low = clean.to_lowercase();

        // Detect trailing "and ..." / "and then ..." provisional app-launch trigger
        // e.g. "Open OBS Studio and then..." -> can already resolve/launch OBS Studio safely!
        for p in ["open ", "launch ", "start "] {
            if let Some(after) = low.strip_prefix(p) {
                let body = clean[p.len()..].trim();
                let mut app_part = body;
                let mut rem_part: Option<&str> = None;
                for sep in [" and then ", ", then ", " then ", " and "] {
                    if let Some(idx) = after.find(sep) {
                        app_part = body[..idx].trim();
                        let r = body[idx + sep.len()..].trim();
                        if !r.is_empty() {
                            rem_part = Some(r);
                        }
                        break;
                    }
                }
                // Wait until at least a complete connector or finished word phrase exists
                // (avoid firing on bare "open o" mid-syllable!).
                let alow = app_part.to_lowercase();
                let skip = alow.starts_with("http")
                    || alow.starts_with("folder ")
                    || alow.starts_with("file ")
                    || alow.contains("new tab")
                    || alow.contains(".com")
                    || alow.contains(".org")
                    || app_part.split_whitespace().count() > 5;
                if !skip && app_part.len() >= 3 {
                    self.application = Some(app_part.to_string());
                    self.action = Some("open_app".into());
                    self.query = rem_part.map(|s| s.to_string());
                    let has_connector = rem_part.is_some()
                        || after.ends_with(" and")
                        || after.ends_with(" and then")
                        || after.ends_with(" then");
                    if has_connector {
                        self.confidence = 0.90;
                        self.completeness = IntentCompleteness::Actionable;
                        let key = alow.trim().to_string();
                        if self.prep_dispatched_for_app.as_deref() != Some(key.as_str()) {
                            self.prep_dispatched_for_app = Some(key);
                            return Some(app_part.to_string());
                        }
                    } else {
                        self.confidence = 0.72;
                        self.completeness = IntentCompleteness::Partial;
                    }
                    return None;
                }
            }
        }

        // Fallback to fast intent recognizer
        match recognize_fast_intent(&clean) {
            FastIntent::SnapWindow { title, position, confidence } => {
                self.action = Some("snap_window".into());
                self.application = title;
                self.target = Some(position);
                self.confidence = confidence;
                self.completeness = IntentCompleteness::Actionable;
            }
            FastIntent::ActivateApp { app_query, confidence } => {
                self.action = Some("activate_app".into());
                self.application = Some(app_query);
                self.confidence = confidence;
                self.completeness = IntentCompleteness::Actionable;
            }
            FastIntent::WindowState { title, action, confidence } => {
                self.action = Some(action.into());
                self.application = title;
                self.confidence = confidence;
                self.completeness = IntentCompleteness::Actionable;
            }
            _ => {
                self.completeness = IntentCompleteness::Partial;
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
    TargetNotFound,
    Timeout,
    Occluded,
    FocusLost,
    Disconnected,
    WindowClosed,
    PermissionBlocked,
    PartialSuccess,
    Unknown,
}

impl FailureCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TargetNotFound => "target_not_found",
            Self::Timeout => "timeout",
            Self::Occluded => "occluded",
            Self::FocusLost => "focus_lost",
            Self::Disconnected => "disconnected",
            Self::WindowClosed => "window_closed",
            Self::PermissionBlocked => "permission_blocked",
            Self::PartialSuccess => "partial_success",
            Self::Unknown => "unknown",
        }
    }

    pub fn recovery_strategy(self, failed_tool: &str) -> &'static str {
        match self {
            Self::TargetNotFound => "Switch targeting tier (CDP -> UIA -> visual fallback) or scroll into view before retrying.",
            Self::Timeout => "Capture a fresh observation and check if the action already took effect before retrying.",
            Self::Occluded => "Bring target window to front (`application_activate` / `switch_application`) before interacting.",
            Self::FocusLost => "Re-activate intended window preserving state, verify focus, then resume remaining step.",
            Self::Disconnected => "Retry connection once or fall back cleanly to local UIA/Win32 execution.",
            Self::WindowClosed => "Check running windows via `application_list_running` and re-open only if needed.",
            Self::PermissionBlocked => "Stop and ask user confirmation; never bypass confirmation gates.",
            Self::PartialSuccess => "Preserve verified completed sub-steps and execute only the unfinished remainder.",
            Self::Unknown => {
                if failed_tool.starts_with("browser_") {
                    "Re-inspect page state with `browser_find_element` or fall back to `uia_snapshot`."
                } else {
                    "Capture fresh observation (`get_desktop_context`) and pick an alternate method."
                }
            }
        }
    }
}

pub fn classify_failure(error_msg: &str) -> FailureCategory {
    let low = error_msg.to_lowercase();
    if low.contains("awaiting_confirmation") || low.contains("confirmation") || low.contains("blocked by") {
        return FailureCategory::PermissionBlocked;
    }
    if low.contains("occluded") || low.contains("covered by") || low.contains("obstructed") {
        return FailureCategory::Occluded;
    }
    if low.contains("focus changed") || low.contains("foreground window changed") {
        return FailureCategory::FocusLost;
    }
    if low.contains("no longer valid") || low.contains("window closed") || low.contains("hwnd") && low.contains("invalid") {
        return FailureCategory::WindowClosed;
    }
    if low.contains("timed out") || low.contains("timeout") || low.contains("did not appear") {
        return FailureCategory::Timeout;
    }
    if low.contains("disconnect") || low.contains("connection") || low.contains("http 5") || low.contains("quota") || low.contains("429") || low.contains("1011") {
        return FailureCategory::Disconnected;
    }
    if low.contains("not found") || low.contains("no matching") || low.contains("couldn't find") || low.contains("missing") || low.contains("stale ui target") {
        return FailureCategory::TargetNotFound;
    }
    if low.contains("partial") || low.contains("unfinished") {
        return FailureCategory::PartialSuccess;
    }
    FailureCategory::Unknown
}

#[derive(Debug, Clone, PartialEq)]
pub enum FastIntent {
    /// Immediately launch/activate resolved app; optional `remainder` continues to LLM agent!
    OpenApp {
        app_query: String,
        remainder: Option<String>,
        confidence: f32,
    },
    /// Immediately switch/activate a running app without changing its window state.
    ActivateApp {
        app_query: String,
        confidence: f32,
    },
    /// Deterministically snap the target (or active) window to a corner/half/center/maximize.
    SnapWindow {
        title: Option<String>,
        position: String,
        confidence: f32,
    },
    /// Deterministically maximize/minimize/restore the target (or active) window.
    WindowState {
        title: Option<String>,
        action: &'static str, // "maximize" | "minimize" | "restore"
        confidence: f32,
    },
    /// List currently running desktop windows directly with zero LLM call.
    ListRunning,
    /// Requires the full LLM planning/reasoning loop.
    FullAgent {
        category: &'static str,
    },
}

fn strip_politeness(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    let mut low = s.to_lowercase();
    const LEADERS: &[&str] = &[
        "hey skydesk",
        "hey skydive",
        "skydesk",
        "skydive",
        "please",
        "can you",
        "could you",
        "would you",
        "kindly",
        "go ahead and",
        "i want you to",
    ];
    loop {
        let mut changed = false;
        for p in LEADERS {
            if let Some(after) = low.strip_prefix(p) {
                if after.starts_with(|c: char| c.is_whitespace() || c == ',' || c == ':') {
                    let cut = low.len() - after.len();
                    s = s[cut..].trim_start_matches(|c: char| c.is_whitespace() || c == ',' || c == ':').to_string();
                    low = s.to_lowercase();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    s.trim().trim_end_matches(['.', '!', '?']).trim().to_string()
}

fn extract_snap_position(low: &str) -> Option<&'static str> {
    if low.contains("top-left") || low.contains("top left") || low.contains("upper left") || low.contains("upper-left") {
        Some("top-left")
    } else if low.contains("top-right") || low.contains("top right") || low.contains("upper right") || low.contains("upper-right") {
        Some("top-right")
    } else if low.contains("bottom-left") || low.contains("bottom left") || low.contains("lower left") || low.contains("lower-left") {
        Some("bottom-left")
    } else if low.contains("bottom-right") || low.contains("bottom right") || low.contains("lower right") || low.contains("lower-right") {
        Some("bottom-right")
    } else if low.contains("left half") || low.ends_with("to the left") || low.ends_with("on the left") || low.ends_with(" left") {
        Some("left")
    } else if low.contains("right half") || low.ends_with("to the right") || low.ends_with("on the right") || low.ends_with(" right") {
        Some("right")
    } else if low.contains("top half") || low.ends_with("to the top") {
        Some("top")
    } else if low.contains("bottom half") || low.ends_with("to the bottom") {
        Some("bottom")
    } else if low.contains("center") || low.contains("centre") {
        Some("center")
    } else {
        None
    }
}

/// Parses high-confidence, reversible, execution-first intents without waiting for an LLM call.
/// Never fast-paths destructive, risky, or ambiguous instructions!
pub fn recognize_fast_intent(raw: &str) -> FastIntent {
    let cleaned = strip_politeness(raw);
    let low = cleaned.to_lowercase();
    if cleaned.is_empty() {
        return FastIntent::FullAgent { category: "empty" };
    }

    // Refuse to fast-path any risky/destructive request so confirmation gates always run.
    if crate::security::classify_command_risk(&cleaned) == crate::security::PermissionLevel::ConfirmRequired
        || crate::security::is_consequential_action(&cleaned)
    {
        return FastIntent::FullAgent { category: "risky" };
    }

    // Running apps query
    if matches!(
        low.as_str(),
        "list running apps" | "what apps are running" | "show running apps" | "list open windows" | "what is open"
    ) {
        return FastIntent::ListRunning;
    }

    // Snap commands: "snap chrome to top-left", "move notepad to the bottom right corner", "snap top-left"
    if (low.starts_with("snap ") || low.starts_with("put ") || low.starts_with("move ") || low.starts_with("tile "))
        && !low.contains("file")
        && !low.contains("folder")
        && !low.contains("mouse")
        && !low.contains("cursor")
        && !low.contains("pointer")
        && !low.contains(" and ")
    {
        if let Some(pos) = extract_snap_position(&low) {
            let mut rest = cleaned
                .split_once(' ')
                .map(|x| x.1)
                .unwrap_or("")
                .to_string();
            for marker in [" to the ", " to ", " into the ", " into ", " on the ", " at the ", " at "] {
                if let Some((head, _)) = rest.to_lowercase().split_once(marker) {
                    rest = rest[..head.len()].trim().to_string();
                    break;
                }
            }
            // Also strip bare trailing position phrases (e.g. "put this window bottom right").
            for tail in [
                "top-left corner", "top left corner", "top-right corner", "top right corner",
                "bottom-left corner", "bottom left corner", "bottom-right corner", "bottom right corner",
                "upper left", "upper right", "lower left", "lower right",
                "top-left", "top left", "top-right", "top right",
                "bottom-left", "bottom left", "bottom-right", "bottom right",
                "left half", "right half", "top half", "bottom half",
                "left", "right", "top", "bottom", "center", "centre",
            ] {
                let rlow_t = rest.to_lowercase();
                if rlow_t.ends_with(tail) {
                    let cut = rest.len().saturating_sub(tail.len());
                    rest = rest[..cut].trim().to_string();
                    break;
                }
            }
            let rlow = rest.to_lowercase();
            let title = if rest.is_empty()
                || matches!(
                    rlow.as_str(),
                    "this" | "it" | "window" | "this window" | "the window" | "active window" | "top-left" | "top-right" | "bottom-left" | "bottom-right" | "left" | "right" | "top" | "bottom" | "center"
                )
            {
                None
            } else {
                Some(rest)
            };
            return FastIntent::SnapWindow {
                title,
                position: pos.into(),
                confidence: 0.94,
            };
        }
    }

    // Simple maximize / minimize / restore
    if !low.contains(" and ") && !low.contains(" then ") {
        for (verb, action) in [
            ("maximize", "maximize"),
            ("minimise", "minimize"),
            ("minimize", "minimize"),
            ("restore", "restore"),
        ] {
            if let Some(rest) = low.strip_prefix(verb) {
                let target_raw = cleaned[verb.len()..].trim();
                if rest.is_empty()
                    || matches!(
                        rest.trim(),
                        "this" | "it" | "window" | "this window" | "the window" | "screen" | "my screen" | "the screen"
                    )
                {
                    return FastIntent::WindowState {
                        title: None,
                        action,
                        confidence: 0.95,
                    };
                }
                if !target_raw.is_empty() && target_raw.split_whitespace().count() <= 4 {
                    return FastIntent::WindowState {
                        title: Some(target_raw.to_string()),
                        action,
                        confidence: 0.90,
                    };
                }
            }
        }
    }

    // Switch / activate app: "switch to chrome", "focus notepad", "bring up antigravity"
    for p in ["switch to ", "focus ", "go to app ", "activate ", "bring up "] {
        if let Some(rest) = low.strip_prefix(p) {
            if !rest.contains(" and ") && !rest.contains("http") && !rest.contains("tab") {
                let app_q = cleaned[p.len()..].trim().to_string();
                if !app_q.is_empty() && app_q.split_whitespace().count() <= 5 {
                    return FastIntent::ActivateApp {
                        app_query: app_q,
                        confidence: 0.91,
                    };
                }
            }
        }
    }

    // Execution-first open app (supports progressive continuation: "open chrome and search for flutter"!)
    for p in ["open ", "launch ", "start "] {
        if let Some(after) = low.strip_prefix(p) {
            let body = cleaned[p.len()..].trim();
            // Skip explicit URLs, folders, or file operations so specialized handlers run.
            if after.starts_with("http://")
                || after.starts_with("https://")
                || after.contains("new tab")
                || after.contains("a tab")
                || after.starts_with("folder ")
                || after.starts_with("the folder")
                || after.starts_with("file ")
                || after.starts_with("my downloads")
                || after.starts_with("downloads")
                || after.starts_with("documents")
                || after.starts_with("desktop")
                || after.contains(".com")
                || after.contains(".org")
                || after.contains(".net")
                || after.contains("windows")
                    && after.split_whitespace().next().is_some_and(|w| matches!(w, "2" | "3" | "4" | "two" | "three" | "four"))
            {
                return FastIntent::FullAgent { category: "browser_or_file" };
            }

            // Check progressive compound command: "open <app> and <rest>" / "open <app>, then <rest>"
            for sep in [" and then ", ", then ", " then ", " and "] {
                if let Some(idx) = after.find(sep) {
                    let app_part = body[..idx].trim();
                    let rem_part = body[idx + sep.len()..].trim();
                    let app_words = app_part.split_whitespace().count();
                    if !app_part.is_empty() && app_words <= 5 && !rem_part.is_empty() {
                        return FastIntent::OpenApp {
                            app_query: app_part.to_string(),
                            remainder: Some(rem_part.to_string()),
                            confidence: 0.90,
                        };
                    }
                }
            }

            if !body.is_empty() && body.split_whitespace().count() <= 5 {
                let b_low = body.to_lowercase();
                let app_clean = b_low
                    .strip_prefix("the app called ")
                    .or_else(|| b_low.strip_prefix("app called "))
                    .or_else(|| b_low.strip_prefix("the "))
                    .map(|tail| body[body.len() - tail.len()..].trim().to_string())
                    .unwrap_or_else(|| body.to_string());
                return FastIntent::OpenApp {
                    app_query: app_clean,
                    remainder: None,
                    confidence: 0.92,
                };
            }
        }
    }

    let cat = if low.contains("form") || low.contains("fill") {
        "form"
    } else if low.contains("search") || low.contains("tab") || low.contains("website") || low.contains("click") {
        "browser_ui"
    } else if low.contains("file") || low.contains("folder") || low.contains("rename") || low.contains("move") || low.contains("copy") {
        "filesystem"
    } else {
        "general"
    };
    FastIntent::FullAgent { category: cat }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_fast_execution_first_intents_and_progressive_split() {
        // Simple app open
        assert!(matches!(
            recognize_fast_intent("Please launch Antigravity."),
            FastIntent::OpenApp { app_query, remainder: None, .. } if app_query == "Antigravity"
        ));

        // Progressive compound: launch Chrome immediately AND keep search remainder!
        assert!(matches!(
            recognize_fast_intent("Open Chrome and search for Flutter desktop window management"),
            FastIntent::OpenApp { app_query, remainder: Some(rem), .. }
                if app_query == "Chrome" && rem == "search for Flutter desktop window management"
        ));

        // Four-corner snap fast path
        assert!(matches!(
            recognize_fast_intent("snap Notepad to the top-left corner"),
            FastIntent::SnapWindow { title: Some(t), position, .. } if t == "Notepad" && position == "top-left"
        ));
        assert!(matches!(
            recognize_fast_intent("put this window bottom right"),
            FastIntent::SnapWindow { title: None, position, .. } if position == "bottom-right"
        ));

        // Destructive commands NEVER fast-path!
        assert!(matches!(
            recognize_fast_intent("delete all files and open notepad"),
            FastIntent::FullAgent { category: "risky" }
        ));

        // Structured failure classification
        assert_eq!(classify_failure("destination is covered by File Explorer"), FailureCategory::Occluded);
        assert_eq!(classify_failure("foreground window focus changed unexpectedly"), FailureCategory::FocusLost);
        assert_eq!(classify_failure("Window handle 123 is no longer valid"), FailureCategory::WindowClosed);
        assert_eq!(classify_failure("No response (timed out)"), FailureCategory::Timeout);
        assert_eq!(classify_failure("target not found in UIA"), FailureCategory::TargetNotFound);
    }

    #[test]
    fn test_a_incremental_intent_prep_fires_once_and_updates_without_relaunch() {
        let mut inc = IncrementalIntent::default();
        // Mid-word incomplete phrase does NOT fire prematurely.
        assert_eq!(inc.update_partial("Open"), None);
        assert_eq!(inc.update_partial("Open OBS Studio"), None);
        // Once connector arrives, safe app-prep fires IMMEDIATELY before sentence finishes!
        assert_eq!(inc.update_partial("Open OBS Studio and then"), Some("OBS Studio".into()));
        let rev_after_prep = inc.revision;
        // Continuation updates query & revision WITHOUT firing a duplicate launch!
        assert_eq!(inc.update_partial("Open OBS Studio and then open the recording settings"), None);
        assert!(inc.revision > rev_after_prep);
        assert_eq!(inc.query.as_deref(), Some("open the recording settings"));

        // Risky partial utterance NEVER pre-dispatches!
        let mut risky = IncrementalIntent::default();
        assert_eq!(risky.update_partial("Open PowerShell and delete all files"), None);
        assert_eq!(risky.completeness, IntentCompleteness::Risky);
    }
}
