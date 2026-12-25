//! General-purpose Adaptive Failure Recovery & Multi-Method Execution Engine.
//!
//! Enforces strict per-method retry caps (default 2; 3rd allowed ONLY with new transient
//! evidence), automatic switching across genuinely different interaction methods
//! (`NativeApi -> BrowserCdp -> UiaSemantic -> Keyboard -> Mouse -> Visual`),
//! 14-category failure classification, destructive/uncertain-outcome retry guards,
//! no-progress detection, and structured audit trails.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecMethod {
    NativeApi,
    UiaSemantic,
    BrowserCdp,
    Keyboard,
    Mouse,
    Visual,
}

impl ExecMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NativeApi => "native_api",
            Self::UiaSemantic => "uia_semantic",
            Self::BrowserCdp => "browser_cdp",
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Visual => "visual",
        }
    }
}

/// Complete 14-category failure taxonomy driving targeted recovery instead of blind retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    TargetNotFound,
    TargetNotVisible,
    TargetNotEnabled,
    ClickNoEffect,
    WrongControl,
    FocusLost,
    UiaUnavailable,
    CdpUnavailable,
    CoordinatesIncorrect,
    MenuClosed,
    UnexpectedDialog,
    StateChangedExternally,
    OutcomeUncertain,
    Unresponsive,
}

impl FailureReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TargetNotFound => "target_not_found",
            Self::TargetNotVisible => "target_not_visible",
            Self::TargetNotEnabled => "target_not_enabled",
            Self::ClickNoEffect => "click_no_effect",
            Self::WrongControl => "wrong_control",
            Self::FocusLost => "focus_lost",
            Self::UiaUnavailable => "uia_unavailable",
            Self::CdpUnavailable => "cdp_unavailable",
            Self::CoordinatesIncorrect => "coordinates_incorrect",
            Self::MenuClosed => "menu_closed",
            Self::UnexpectedDialog => "unexpected_dialog",
            Self::StateChangedExternally => "state_changed_externally",
            Self::OutcomeUncertain => "outcome_uncertain",
            Self::Unresponsive => "unresponsive",
        }
    }

    pub fn recovery_action(self) -> &'static str {
        match self {
            Self::TargetNotFound => "Explore app structure & scroll viewport before re-targeting.",
            Self::TargetNotVisible => "Scroll enclosing container / ScrollIntoView and re-observe.",
            Self::TargetNotEnabled => "Stop retrying — inspect why the control is disabled.",
            Self::ClickNoEffect => "Switch to a genuinely different interaction method (keyboard/mouse/semantic).",
            Self::WrongControl => "Re-observe and re-identify target using accessible name & context.",
            Self::FocusLost => "Restore foreground window focus and verify before continuing.",
            Self::UiaUnavailable => "Switch to CDP, keyboard navigation, or calibrated mouse.",
            Self::CdpUnavailable => "Switch to UI Automation, keyboard navigation, or calibrated mouse.",
            Self::CoordinatesIncorrect => "Re-capture bounds & recalibrate through coords.rs.",
            Self::MenuClosed => "Reopen dropdown/menu and inspect fresh popup options.",
            Self::UnexpectedDialog => "Inspect the open dialog before continuing.",
            Self::StateChangedExternally => "Reconcile new live desktop state before acting.",
            Self::OutcomeUncertain => "Verify resulting state BEFORE any retry (never double-submit!).",
            Self::Unresponsive => "Wait briefly, check window responsiveness, then recover.",
        }
    }

    /// True if retrying the SAME method blindly could duplicate side effects or loop pointlessly.
    pub fn stops_same_method(self) -> bool {
        matches!(
            self,
            Self::TargetNotEnabled
                | Self::UiaUnavailable
                | Self::CdpUnavailable
                | Self::OutcomeUncertain
                | Self::UnexpectedDialog
        )
    }
}

pub fn classify_reason(err: &str) -> FailureReason {
    let low = err.to_lowercase();
    if low.contains("disabled") || low.contains("not enabled") {
        FailureReason::TargetNotEnabled
    } else if low.contains("off-screen") || low.contains("offscreen") || low.contains("not visible") || low.contains("outside viewport") || low.contains("below the fold") {
        FailureReason::TargetNotVisible
    } else if low.contains("cdp") && (low.contains("not connected") || low.contains("unavailable") || low.contains("refused") || low.contains("no active")) {
        FailureReason::CdpUnavailable
    } else if low.contains("uia") && (low.contains("unavailable") || low.contains("timeout") || low.contains("lacks semantic") || low.contains("pattern failed")) {
        FailureReason::UiaUnavailable
    } else if low.contains("focus changed") || low.contains("focus lost") || low.contains("foreground window changed") {
        FailureReason::FocusLost
    } else if low.contains("menu") && low.contains("closed") {
        FailureReason::MenuClosed
    } else if low.contains("unexpected dialog") || low.contains("confirmation dialog") {
        FailureReason::UnexpectedDialog
    } else if low.contains("stale observation") || low.contains("moved") || low.contains("resized") || low.contains("closed externally") {
        FailureReason::StateChangedExternally
    } else if low.contains("drift") || low.contains("out-of-range") || low.contains("outside the virtual") {
        FailureReason::CoordinatesIncorrect
    } else if low.contains("timed out") || low.contains("unresponsive") {
        FailureReason::Unresponsive
    } else if low.contains("unverified") || low.contains("uncertain") || low.contains("may already") {
        FailureReason::OutcomeUncertain
    } else if low.contains("wrong") || low.contains("mismatch") {
        FailureReason::WrongControl
    } else if low.contains("no effect") || low.contains("unchanged") {
        FailureReason::ClickNoEffect
    } else {
        FailureReason::TargetNotFound
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_attempts_per_method: usize,
    pub allow_third_on_new_evidence: bool,
    pub max_total_attempts: usize,
    pub max_recovery_cycles: usize,
    pub max_no_progress: usize,
    pub deadline_ms: u64,
    /// When true, NEVER retry blindly after an uncertain outcome (typing, delete, submit, payment, timer creation!).
    pub destructive_or_non_idempotent: bool,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts_per_method: 2,
            allow_third_on_new_evidence: true,
            max_total_attempts: 8,
            max_recovery_cycles: 3,
            max_no_progress: 3,
            deadline_ms: 25_000,
            destructive_or_non_idempotent: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AttemptStep {
    pub method: ExecMethod,
    pub attempt: usize,
    pub ok: bool,
    pub verified: bool,
    pub state_changed: bool,
    pub failure_reason: Option<FailureReason>,
    pub detail: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MethodOutcome {
    pub ok: bool,
    pub verified: bool,
    pub state_changed: bool,
    pub new_transient_evidence: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdaptiveResult {
    pub ok: bool,
    pub verified: bool,
    pub winning_method: Option<ExecMethod>,
    pub summary: String,
    pub total_attempts: usize,
    pub recovery_cycles: usize,
    pub elapsed_ms: u64,
    pub stopped_reason: String,
    pub trace: Vec<AttemptStep>,
}

/// Executes an ordered list of genuinely different interaction methods under strict retry,
/// failure-classification, no-progress, destructive-safety, and deadline bounds.
pub fn execute_with_fallback<'a>(
    target: &str,
    policy: &RetryPolicy,
    methods: Vec<(ExecMethod, Box<dyn FnMut(usize) -> MethodOutcome + 'a>)>,
) -> AdaptiveResult {
    let start = Instant::now();
    let deadline = start + Duration::from_millis(policy.deadline_ms.max(1000));
    let mut trace: Vec<AttemptStep> = Vec::new();
    let mut total_attempts = 0usize;
    let mut recovery_cycles = 0usize;
    let mut no_progress_streak = 0usize;

    for (idx, (method, mut runner)) in methods.into_iter().enumerate() {
        if idx > 0 {
            recovery_cycles += 1;
            if recovery_cycles > policy.max_recovery_cycles {
                return AdaptiveResult {
                    ok: false,
                    verified: false,
                    winning_method: None,
                    summary: format!("Stopped after exhausting {recovery_cycles} recovery cycles for “{target}”."),
                    total_attempts,
                    recovery_cycles,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    stopped_reason: "max_recovery_cycles".into(),
                    trace,
                };
            }
        }

        let mut allowed_for_method = policy.max_attempts_per_method.clamp(1, 3);
        let mut attempt = 0usize;
        while attempt < allowed_for_method {
            if Instant::now() >= deadline {
                return AdaptiveResult {
                    ok: false,
                    verified: false,
                    winning_method: None,
                    summary: format!("Task deadline exceeded while acting on “{target}”."),
                    total_attempts,
                    recovery_cycles,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    stopped_reason: "deadline_exceeded".into(),
                    trace,
                };
            }
            if total_attempts >= policy.max_total_attempts {
                return AdaptiveResult {
                    ok: false,
                    verified: false,
                    winning_method: None,
                    summary: format!("Reached max total attempts ({}) for “{target}”.", policy.max_total_attempts),
                    total_attempts,
                    recovery_cycles,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    stopped_reason: "max_total_attempts".into(),
                    trace,
                };
            }

            attempt += 1;
            total_attempts += 1;
            let t0 = Instant::now();
            let out = runner(attempt);
            let ms = t0.elapsed().as_millis() as u64;

            if out.ok && out.verified {
                trace.push(AttemptStep {
                    method,
                    attempt,
                    ok: true,
                    verified: true,
                    state_changed: out.state_changed,
                    failure_reason: None,
                    detail: out.detail.clone(),
                    elapsed_ms: ms,
                });
                return AdaptiveResult {
                    ok: true,
                    verified: true,
                    winning_method: Some(method),
                    summary: out.detail,
                    total_attempts,
                    recovery_cycles,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    stopped_reason: "verified_success".into(),
                    trace,
                };
            }

            let reason = if out.ok && !out.verified {
                FailureReason::OutcomeUncertain
            } else {
                classify_reason(&out.detail)
            };
            trace.push(AttemptStep {
                method,
                attempt,
                ok: out.ok,
                verified: out.verified,
                state_changed: out.state_changed,
                failure_reason: Some(reason),
                detail: out.detail.clone(),
                elapsed_ms: ms,
            });

            if out.state_changed {
                no_progress_streak = 0;
            } else {
                no_progress_streak += 1;
            }

            // CRITICAL: Never blindly retry destructive / non-idempotent or uncertain actions!
            if policy.destructive_or_non_idempotent || reason == FailureReason::OutcomeUncertain {
                return AdaptiveResult {
                    ok: out.ok,
                    verified: false,
                    winning_method: if out.ok { Some(method) } else { None },
                    summary: format!(
                        "Stopped without blind retry on “{target}” ({}): {} Verify actual state before retrying.",
                        reason.as_str(),
                        out.detail
                    ),
                    total_attempts,
                    recovery_cycles,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    stopped_reason: "uncertain_or_non_idempotent".into(),
                    trace,
                };
            }

            // Hard stop if the target is genuinely disabled (never loop!).
            if reason == FailureReason::TargetNotEnabled {
                return AdaptiveResult {
                    ok: false,
                    verified: false,
                    winning_method: None,
                    summary: format!("Stopped: “{target}” is disabled — {}", out.detail),
                    total_attempts,
                    recovery_cycles,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    stopped_reason: "target_disabled".into(),
                    trace,
                };
            }

            // Allow a 3rd attempt ONLY when new transient evidence appeared.
            if attempt == policy.max_attempts_per_method
                && policy.allow_third_on_new_evidence
                && out.new_transient_evidence
                && allowed_for_method < 3
            {
                allowed_for_method = 3;
            }

            if reason.stops_same_method() {
                break; // Switch immediately to the next genuinely different method!
            }
            if no_progress_streak >= policy.max_no_progress {
                no_progress_streak = 0;
                break; // Stop hammering a non-responsive method; switch strategy!
            }
        }
    }

    let last = trace.last().map(|s| s.detail.as_str()).unwrap_or("no methods available");
    AdaptiveResult {
        ok: false,
        verified: false,
        winning_method: None,
        summary: format!(
            "All {} interaction attempt(s) across {} recovery cycle(s) failed for “{target}”. Last error: {last}",
            total_attempts, recovery_cycles
        ),
        total_attempts,
        recovery_cycles,
        elapsed_ms: start.elapsed().as_millis() as u64,
        stopped_reason: "methods_exhausted".into(),
        trace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_from_failing_uia_to_keyboard_and_caps_attempts() {
        let mut uia_calls = 0;
        let mut kb_calls = 0;
        let res = execute_with_fallback(
            "Start",
            &RetryPolicy::default(),
            vec![
                (
                    ExecMethod::UiaSemantic,
                    Box::new(|_| {
                        uia_calls += 1;
                        MethodOutcome {
                            ok: false,
                            verified: false,
                            state_changed: false,
                            new_transient_evidence: false,
                            detail: "no effect after invoke".into(),
                        }
                    }),
                ),
                (
                    ExecMethod::Keyboard,
                    Box::new(|_| {
                        kb_calls += 1;
                        MethodOutcome {
                            ok: true,
                            verified: true,
                            state_changed: true,
                            new_transient_evidence: false,
                            detail: "Activated via Enter key".into(),
                        }
                    }),
                ),
            ],
        );
        assert!(res.ok && res.verified);
        assert_eq!(res.winning_method, Some(ExecMethod::Keyboard));
        assert_eq!(uia_calls, 2); // capped at default 2!
        assert_eq!(kb_calls, 1);
        assert_eq!(res.recovery_cycles, 1);
    }

    #[test]
    fn stops_on_disabled_and_never_blind_retries_uncertain_outcome() {
        let mut calls = 0;
        let r_dis = execute_with_fallback(
            "Submit",
            &RetryPolicy::default(),
            vec![
                (
                    ExecMethod::UiaSemantic,
                    Box::new(|_| {
                        calls += 1;
                        MethodOutcome { ok: false, verified: false, state_changed: false, new_transient_evidence: false, detail: "Button 'Submit' is disabled".into() }
                    }),
                ),
                (ExecMethod::Mouse, Box::new(|_| panic!("must not switch to mouse on disabled button"))),
            ],
        );
        assert!(!r_dis.ok && r_dis.stopped_reason == "target_disabled" && calls == 1);

        let mut u_calls = 0;
        let r_unc = execute_with_fallback(
            "Pay",
            &RetryPolicy { destructive_or_non_idempotent: true, ..Default::default() },
            vec![(
                ExecMethod::BrowserCdp,
                Box::new(|_| {
                    u_calls += 1;
                    MethodOutcome { ok: true, verified: false, state_changed: false, new_transient_evidence: false, detail: "verification delayed".into() }
                }),
            )],
        );
        assert!(!r_unc.verified && r_unc.stopped_reason == "uncertain_or_non_idempotent" && u_calls == 1);
    }

    #[test]
    fn exhausts_all_methods_honestly_without_looping() {
        let res = execute_with_fallback(
            "Ghost Button",
            &RetryPolicy::default(),
            vec![
                (ExecMethod::UiaSemantic, Box::new(|_| MethodOutcome { ok: false, verified: false, state_changed: false, new_transient_evidence: false, detail: "UIA pattern failed".into() })),
                (ExecMethod::Keyboard, Box::new(|_| MethodOutcome { ok: false, verified: false, state_changed: false, new_transient_evidence: false, detail: "no effect".into() })),
                (ExecMethod::Mouse, Box::new(|_| MethodOutcome { ok: false, verified: false, state_changed: false, new_transient_evidence: false, detail: "no effect".into() })),
            ],
        );
        assert!(!res.ok && res.stopped_reason == "methods_exhausted");
        assert!(res.total_attempts <= 5); // UIA stopped after 1 (stops_same_method), KB 2, Mouse 2!
    }
}
