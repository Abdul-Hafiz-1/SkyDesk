//! Execution-First `IntentExecutionEngine` & Structured Failure Recovery.
//!
//! Coordinates progressive intent recognition, confidence-aware immediate dispatch
//! for high-confidence reversible actions, safe preparation before continuing multi-step
//! tasks ("Open Chrome and search for Flutter" -> launch Chrome immediately, continue search),
//! and structured failure categorization for targeted recovery without replaying completed steps.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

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
}
