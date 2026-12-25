//! Centralized, serialized desktop action controller.
//!
//! Guarantees that AT MOST ONE mutating desktop action executes at a time across both
//! Gemini Live voice calls and typed agent commands, enforces strict
//! `EXECUTE -> SETTLE -> OBSERVE -> VERIFY` ordering, rejects duplicate/stale queued
//! actions, and guarantees lock release even on error, timeout, or panic (`Drop` guard).

#![allow(dead_code)]

use crate::diagnostics;
use crate::security;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Created,
    Understanding,
    Ready,
    Executing,
    WaitingForEnvironment,
    Recovering,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionState {
    Planned,
    Running,
    Completed,
    Verified,
    Interrupted,
    Failed,
    RecoveryRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationState {
    Verified,
    Unverified,
    Failed,
    NotObserved,
}

impl VerificationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unverified => "unverified",
            Self::Failed => "failed",
            Self::NotObserved => "not_observed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub observation_id: u64,
    pub execution_id: u64,
    pub captured_at_ms: u128,
    pub capture_ok: bool,
    pub capture_error: String,
    pub window_title: String,
    pub monitor_index: usize,
    pub frame_w: u32,
    pub frame_h: u32,
    pub uia_summary: String,
    pub screen_latency_ms: u64,
    pub uia_latency_ms: u64,
    pub diff_score: f32,
}

impl Observation {
    pub fn failed(exec_id: u64, err: impl Into<String>) -> Self {
        Self {
            observation_id: 0,
            execution_id: exec_id,
            captured_at_ms: now_ms(),
            capture_ok: false,
            capture_error: err.into(),
            window_title: String::new(),
            monitor_index: 0,
            frame_w: 0,
            frame_h: 0,
            uia_summary: String::new(),
            screen_latency_ms: 0,
            uia_latency_ms: 0,
            diff_score: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveAction {
    pub exec_id: u64,
    pub tool_name: String,
    pub signature: String,
    pub started: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Execute { exec_id: u64 },
    ReadOnly { exec_id: u64 },
    RejectBusy { active_exec_id: u64, active_tool: String, reason: String },
    RejectDuplicate { reason: String },
    RejectStale { awaiting_exec_id: u64, reason: String },
    RejectCancelled,
}

#[derive(Debug, Default)]
struct ControllerState {
    active: Option<ActiveAction>,
    last_completed_exec_id: u64,
    last_observed_exec_id: u64,
    last_observation_id: u64,
    /// `(signature, exec_id, obs_id, finished_at)` for semantic duplicate rejection.
    recent_actions: Vec<(String, u64, u64, Instant)>,
    /// Tracks recent `open_tab` / `open_url` requests to prevent opening duplicate tabs.
    recent_urls: Vec<(String, Instant)>,
    /// Tracks `(tool_name, state_sig)` oscillation across last 6 mutating calls.
    recent_sigs: Vec<String>,
    /// Consecutive unchanged observations on the same action signature.
    unchanged_streak: u32,
    /// Per-signature failure circuit breaker: `(signature, fail_count, last_failed_at)`.
    /// Stops repeating identical failed operations (e.g. broken OBS launch) without poisoning
    /// unrelated requests!
    failure_breakers: Vec<(String, u32, Instant)>,
    task_state: Option<TaskState>,
}

pub struct DesktopActionController {
    next_exec_id: AtomicU64,
    state: Mutex<ControllerState>,
    global_cancel: Arc<AtomicBool>,
}

impl Default for DesktopActionController {
    fn default() -> Self {
        Self::new()
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Canonical semantic signature that strips volatile whitespace and collapses
/// duplicate tab/open/click/scroll requests.
pub fn action_signature(tool_name: &str, args: &serde_json::Value) -> String {
    match tool_name {
        "open_url" | "browser_open_tab" | "browser_navigate" => {
            let u = args
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .trim_end_matches('/')
                .to_lowercase();
            format!("tab_url:{u}")
        }
        "scroll" => {
            let dir = args.get("direction").and_then(|v| v.as_str()).unwrap_or("down").to_lowercase();
            format!("scroll:{dir}")
        }
        "adjust_numeric" => {
            let target = args.get("selector").or_else(|| args.get("label")).and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let delta = args.get("delta").and_then(|v| v.as_i64()).unwrap_or(0);
            format!("numeric:{target}:{delta}")
        }
        _ => format!("{tool_name}:{}", args),
    }
}

/// True ONLY for tools that modify desktop, window, browser, mouse, keyboard, or focus state.
/// Read-only inspection and info tools run independently without blocking.
pub fn is_mutating_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "click"
            | "double_click"
            | "right_click"
            | "move_mouse"
            | "drag"
            | "scroll"
            | "type_text"
            | "press_key"
            | "hotkey"
            | "press_keys"
            | "adjust_numeric"
            | "open_application"
            | "application_open"
            | "application_activate"
            | "dismiss_dialog"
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
            | "open_url"
            | "tile_windows"
            | "uia_invoke"
            | "uia_set_value"
            | "uia_fill_form"
            | "uia_toggle"
            | "uia_select"
            | "uia_select_dropdown"
            | "uia_expand_collapse"
            | "uia_scroll_container"
            | "uia_act_in_context"
            | "browser_navigate"
            | "browser_open_tab"
            | "browser_close_tab"
            | "browser_select_option"
            | "browser_toggle_checkbox"
            | "browser_select_account"
            | "browser_click"
            | "browser_fill"
            | "browser_fill_form"
            | "browser_upload_file"
            | "browser_drag_drop"
            | "chess_make_move"
            | "scroll_to_element"
            | "upload_file_dialog"
            | "create_folder"
            | "copy_file"
            | "move_file"
            | "rename_file"
            | "delete_file"
            | "empty_recycle_bin"
            | "open_file"
            | "run_batch"
    )
}

/// Tools that benefit from temporarily entering Precision capture mode (~2 fps).
pub fn is_precision_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "drag" | "move_mouse" | "click" | "double_click" | "right_click" | "adjust_numeric"
    )
}

/// RAII guard guaranteeing the global desktop lock is released even on error, timeout, or panic.
pub struct ExecGuard<'a> {
    ctrl: &'a DesktopActionController,
    pub exec_id: u64,
    released: bool,
}

impl<'a> ExecGuard<'a> {
    pub fn finish(mut self, obs_id: u64, observed_ok: bool) {
        self.ctrl.release(self.exec_id, obs_id, observed_ok);
        self.released = true;
    }
}

impl<'a> Drop for ExecGuard<'a> {
    fn drop(&mut self) {
        if !self.released {
            self.ctrl.release(self.exec_id, 0, false);
        }
    }
}

impl DesktopActionController {
    pub fn new() -> Self {
        Self {
            next_exec_id: AtomicU64::new(1),
            state: Mutex::new(ControllerState::default()),
            global_cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.global_cancel.clone()
    }

    pub fn trigger_cancel(&self) {
        self.global_cancel.store(true, Ordering::Relaxed);
        diagnostics::record(0, "ctrl_cancel", false, "Global action controller cancel engaged");
    }

    pub fn reset_cancel(&self) {
        self.global_cancel.store(false, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.global_cancel.load(Ordering::Relaxed) || security::is_killed()
    }

    pub fn active_summary(&self) -> Option<(u64, String, u64)> {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.active
            .as_ref()
            .map(|a| (a.exec_id, a.tool_name.clone(), a.started.elapsed().as_millis() as u64))
    }

    /// Attempts to admit an incoming tool request.
    /// - Read-only tools are admitted immediately as `ReadOnly`.
    /// - Mutating tools require:
    ///   1. Not cancelled / emergency stopped.
    ///   2. No other mutating action currently executing (`RejectBusy`).
    ///   3. Fresh observation already recorded for the previous mutating action (`RejectStale`).
    ///   4. Not a duplicate URL/tab open or same action on unchanged observation (`RejectDuplicate`).
    pub fn try_admit(&self, tool_name: &str, args: &serde_json::Value, require_fresh_obs: bool) -> Admission {
        let exec_id = self.next_exec_id.fetch_add(1, Ordering::Relaxed);
        if self.is_cancelled() {
            return Admission::RejectCancelled;
        }
        if !is_mutating_tool(tool_name) {
            return Admission::ReadOnly { exec_id };
        }

        let sig = action_signature(tool_name, args);
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(active) = &g.active {
            // Same tool/signature arriving while still executing is explicitly a duplicate.
            if active.signature == sig {
                diagnostics::record(
                    exec_id,
                    "ctrl_reject_dup",
                    false,
                    format!("{tool_name} duplicate while exec #{} still running", active.exec_id),
                );
                return Admission::RejectDuplicate {
                    reason: format!(
                        "Duplicate `{tool_name}` rejected: identical action (exec #{}) is already executing.",
                        active.exec_id
                    ),
                };
            }
            diagnostics::record(
                exec_id,
                "ctrl_reject_busy",
                false,
                format!("{tool_name} blocked while exec #{} ({}) runs", active.exec_id, active.tool_name),
            );
            return Admission::RejectBusy {
                active_exec_id: active.exec_id,
                active_tool: active.tool_name.clone(),
                reason: format!(
                    "Desktop busy executing `{}` (exec #{}). Wait for completion and fresh observation before issuing `{tool_name}`.",
                    active.tool_name, active.exec_id
                ),
            };
        }

        if require_fresh_obs && g.last_completed_exec_id > 0 && g.last_observed_exec_id < g.last_completed_exec_id {
            let awaiting = g.last_completed_exec_id;
            diagnostics::record(
                exec_id,
                "ctrl_reject_stale",
                false,
                format!("{tool_name} blocked awaiting observation for exec #{awaiting}"),
            );
            return Admission::RejectStale {
                awaiting_exec_id: awaiting,
                reason: format!(
                    "Stale observation: waiting for post-action observation of exec #{awaiting} before running `{tool_name}`."
                ),
            };
        }

        // Per-signature circuit breaker: block repeating an identical failing operation >= 2x within 30s
        // (does NOT affect unrelated apps/tools!).
        let now_cb = Instant::now();
        g.failure_breakers.retain(|(_, _, t)| now_cb.duration_since(*t).as_secs() < 30);
        if let Some((_, count, _)) = g.failure_breakers.iter().find(|(s, _, _)| s == &sig) {
            if *count >= 2 {
                diagnostics::record(
                    exec_id,
                    "ctrl_circuit_breaker",
                    false,
                    format!("{tool_name} circuit open after {count} identical failures"),
                );
                return Admission::RejectDuplicate {
                    reason: format!(
                        "Circuit breaker stopped repeated `{tool_name}` after {count} identical failed attempts. Change parameters or try a different strategy (unrelated actions remain available)."
                    ),
                };
            }
        }

        // Prevent duplicate tab/URL opens within 6 seconds unless URL changed.
        if matches!(tool_name, "open_url" | "browser_open_tab") {
            let now = Instant::now();
            g.recent_urls.retain(|(_, t)| now.duration_since(*t).as_secs() < 6);
            if g.recent_urls.iter().any(|(u, _)| u == &sig) {
                diagnostics::record(exec_id, "ctrl_reject_dup_tab", false, &sig);
                return Admission::RejectDuplicate {
                    reason: "Duplicate tab/URL open rejected: this exact URL was just opened within the last 6 seconds. Inspect open tabs instead.".to_string(),
                };
            }
            g.recent_urls.push((sig.clone(), now));
        }

        // Reject exact same mutating action repeated on the SAME observation ID (stale retry)
        // for click / double_click / scroll / drag / numeric bursts.
        if g.last_observation_id > 0
            && matches!(
                tool_name,
                "click" | "double_click" | "right_click" | "scroll" | "drag" | "adjust_numeric" | "open_folder"
            )
        {
            if let Some((_, prev_exec, prev_obs, _)) = g.recent_actions.iter().rev().find(|(s, _, _, _)| s == &sig) {
                if *prev_obs == g.last_observation_id {
                    diagnostics::record(
                        exec_id,
                        "ctrl_reject_same_obs",
                        false,
                        format!("{tool_name} repeated on unchanged obs #{}", g.last_observation_id),
                    );
                    return Admission::RejectDuplicate {
                        reason: format!(
                            "Blocked repeated `{tool_name}` on unchanged observation #{} (already ran in exec #{prev_exec}). Observe a fresh screen state or pick a different action.",
                            g.last_observation_id
                        ),
                    };
                }
            }
        }

        // Detect rapid A->B->A->B oscillation across last 4 mutating actions.
        if g.recent_sigs.len() >= 3 {
            let n = g.recent_sigs.len();
            if g.recent_sigs[n - 2] == sig && g.recent_sigs[n - 1] == g.recent_sigs[n - 3] && sig != g.recent_sigs[n - 1] {
                diagnostics::record(exec_id, "ctrl_oscillation", false, format!("Oscillation detected on {tool_name}"));
                return Admission::RejectDuplicate {
                    reason: format!(
                        "Loop/oscillation detected: alternating repeatedly with `{tool_name}`. Stop and inspect the current state or ask the user."
                    ),
                };
            }
        }

        g.active = Some(ActiveAction {
            exec_id,
            tool_name: tool_name.to_string(),
            signature: sig.clone(),
            started: Instant::now(),
        });
        g.recent_sigs.push(sig);
        if g.recent_sigs.len() > 8 {
            g.recent_sigs.remove(0);
        }
        diagnostics::record(exec_id, "ctrl_admitted", true, format!("exec #{exec_id} {tool_name}"));
        Admission::Execute { exec_id }
    }

    pub fn guard(&self, exec_id: u64) -> ExecGuard<'_> {
        ExecGuard {
            ctrl: self,
            exec_id,
            released: false,
        }
    }

    /// Marks the active execution finished and optionally records its observation ID.
    /// If `obs_id == 0` / `!observed_ok`, subsequent mutating actions remain blocked until
    /// `record_observation(exec_id, obs_id)` explicitly closes the loop!
    pub fn release(&self, exec_id: u64, obs_id: u64, observed_ok: bool) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut sig = String::new();
        let mut tool = String::new();
        let mut dur_ms = 0u64;
        if let Some(a) = &g.active {
            if a.exec_id == exec_id {
                sig = a.signature.clone();
                tool = a.tool_name.clone();
                dur_ms = a.started.elapsed().as_millis() as u64;
                g.active = None;
            }
        }
        if !sig.is_empty() {
            g.recent_actions.push((sig, exec_id, obs_id, Instant::now()));
            if g.recent_actions.len() > 32 {
                g.recent_actions.remove(0);
            }
        }
        if exec_id > g.last_completed_exec_id {
            g.last_completed_exec_id = exec_id;
        }
        if observed_ok && obs_id > 0 {
            g.last_observed_exec_id = g.last_observed_exec_id.max(exec_id);
            g.last_observation_id = obs_id;
        }
        diagnostics::record(
            exec_id,
            "ctrl_released",
            true,
            format!("exec #{exec_id} {tool} {dur_ms}ms obs=#{obs_id} observed={observed_ok}"),
        );
    }

    /// Explicitly marks a fresh post-action observation captured AFTER `exec_id` completed.
    pub fn record_observation(&self, exec_id: u64, obs_id: u64, changed: bool) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if exec_id >= g.last_completed_exec_id {
            g.last_observed_exec_id = g.last_observed_exec_id.max(exec_id);
        }
        if obs_id > 0 {
            g.last_observation_id = obs_id;
        }
        if changed {
            g.unchanged_streak = 0;
        } else {
            g.unchanged_streak = g.unchanged_streak.saturating_add(1);
        }
        diagnostics::record(
            exec_id,
            "ctrl_observed",
            true,
            format!("obs=#{obs_id} for exec #{exec_id} changed={changed} unchanged_streak={}", g.unchanged_streak),
        );
    }

    pub fn unchanged_streak(&self) -> u32 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).unchanged_streak
    }

    /// Marks the active observation failed/unavailable while still advancing the gate cleanly
    /// if the caller explicitly chose to unblock after reporting the failure honestly.
    pub fn acknowledge_failed_observation(&self, exec_id: u64) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if exec_id >= g.last_completed_exec_id {
            g.last_observed_exec_id = g.last_observed_exec_id.max(exec_id);
        }
    }

    /// Records a failed execution for per-signature circuit breaking (isolated to that exact signature!).
    pub fn record_failure(&self, tool_name: &str, args: &serde_json::Value) {
        let sig = action_signature(tool_name, args);
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some((_, count, ts)) = g.failure_breakers.iter_mut().find(|(s, _, _)| s == &sig) {
            *count += 1;
            *ts = now;
        } else {
            g.failure_breakers.push((sig, 1, now));
        }
    }

    /// Ensures the controller returns to a healthy idle state after a task ends or fails
    /// so the NEXT independent user request ALWAYS executes without restarting SkyDesk!
    pub fn ensure_healthy_idle(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stale) = g.active.take() {
            diagnostics::record(
                stale.exec_id,
                "ctrl_health_recover",
                false,
                format!("Cleared stale active lock for `{}` ({}ms)", stale.tool_name, stale.started.elapsed().as_millis()),
            );
        }
        g.last_observed_exec_id = g.last_observed_exec_id.max(g.last_completed_exec_id);
        g.task_state = Some(TaskState::Completed);
        self.global_cancel.store(false, Ordering::Relaxed);
    }

    pub fn set_task_state(&self, st: TaskState) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.task_state = Some(st);
    }

    pub fn reset_for_tests(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *g = ControllerState::default();
        self.global_cancel.store(false, Ordering::Relaxed);
    }
}

static GLOBAL_CTRL: OnceLock<DesktopActionController> = OnceLock::new();

pub fn global() -> &'static DesktopActionController {
    GLOBAL_CTRL.get_or_init(DesktopActionController::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_i_rejects_parallel_and_stale_actions_and_releases_on_drop() {
        let c = DesktopActionController::new();

        // First mutating call admitted.
        let a1 = c.try_admit("click", &json!({"label": "Save"}), true);
        let id1 = match a1 {
            Admission::Execute { exec_id } => exec_id,
            other => panic!("expected Execute, got {other:?}"),
        };

        // Rapid parallel different action rejected as busy.
        let a2 = c.try_admit("scroll", &json!({"direction": "down"}), true);
        assert!(matches!(a2, Admission::RejectBusy { .. }));

        // Rapid duplicate action rejected as duplicate.
        let a3 = c.try_admit("click", &json!({"label": "Save"}), true);
        assert!(matches!(a3, Admission::RejectDuplicate { .. }));

        // Independent read-only action runs cleanly even while mutating action is in flight!
        let r1 = c.try_admit("get_active_window", &json!({}), true);
        assert!(matches!(r1, Admission::ReadOnly { .. }));

        // Simulate panic/early exit (Drop guard releases lock without observation).
        {
            let _guard = c.guard(id1);
        }

        // Next dependent action MUST be rejected as STALE until fresh observation arrives!
        let a4 = c.try_admit("click", &json!({"label": "Next"}), true);
        assert!(matches!(a4, Admission::RejectStale { .. }), "got {a4:?}");

        // Record fresh observation for exec #1 -> next action is allowed!
        c.record_observation(id1, 101, true);
        let a5 = c.try_admit("click", &json!({"label": "Next"}), true);
        assert!(matches!(a5, Admission::Execute { .. }), "got {a5:?}");
    }

    #[test]
    fn test_a_prevents_duplicate_single_tab_open() {
        let c = DesktopActionController::new();
        let id1 = match c.try_admit("browser_open_tab", &json!({"url": "https://example.com"}), true) {
            Admission::Execute { exec_id } => exec_id,
            other => panic!("expected Execute, got {other:?}"),
        };
        c.release(id1, 50, true);

        // Second request for the exact same tab URL within 6s MUST be rejected!
        let dup = c.try_admit("browser_open_tab", &json!({"url": "https://example.com/"}), true);
        assert!(matches!(dup, Admission::RejectDuplicate { .. }), "got {dup:?}");
    }

    #[test]
    fn detects_oscillation_and_respects_cancel() {
        let c = DesktopActionController::new();
        let steps = [
            ("scroll", json!({"direction": "down"})),
            ("scroll", json!({"direction": "up"})),
            ("scroll", json!({"direction": "down"})),
        ];
        for (i, (name, args)) in steps.iter().enumerate() {
            let id = match c.try_admit(name, args, true) {
                Admission::Execute { exec_id } => exec_id,
                other => panic!("step {i} expected Execute, got {other:?}"),
            };
            c.release(id, (i as u64) + 10, true);
        }
        // 4th step alternating back to "up" triggers oscillation guard!
        let osc = c.try_admit("scroll", &json!({"direction": "up"}), true);
        assert!(matches!(osc, Admission::RejectDuplicate { .. }), "got {osc:?}");

        c.trigger_cancel();
        assert!(matches!(c.try_admit("click", &json!({"label": "OK"}), true), Admission::RejectCancelled));
    }

    #[test]
    fn test_g_and_h_cancel_and_stale_observation_gate() {
        let c = DesktopActionController::new();
        let id1 = match c.try_admit("drag", &json!({"start_x": 100, "start_y": 100, "end_x": 300, "end_y": 300}), true) {
            Admission::Execute { exec_id } => exec_id,
            other => panic!("expected Execute, got {other:?}"),
        };
        // Test H: simulate slow action completing without an observation yet.
        c.release(id1, 0, false);
        assert!(
            matches!(c.try_admit("click", &json!({"label": "Next"}), true), Admission::RejectStale { .. }),
            "dependent action MUST wait for fresh post-action observation"
        );
        // Once fresh observation arrives, gate unlocks cleanly.
        c.record_observation(id1, 202, true);
        let id2 = match c.try_admit("click", &json!({"label": "Next"}), true) {
            Admission::Execute { exec_id } => exec_id,
            other => panic!("expected Execute after fresh observation, got {other:?}"),
        };
        // Test G: cancel immediately blocks queued/new actions and releases guard cleanly.
        {
            let _g = c.guard(id2);
            c.trigger_cancel();
        }
        assert!(c.active_summary().is_none(), "lock must be released after cancel");
        assert!(matches!(c.try_admit("scroll", &json!({"direction": "down"}), true), Admission::RejectCancelled));
    }

    #[test]
    fn test_e_circuit_breaker_and_health_recovery_isolate_failures() {
        let c = DesktopActionController::new();
        let bad_args = json!({"app": "broken_obs_cfg"});
        // Fail twice identically -> circuit opens ONLY for that exact failing signature!
        for i in 0..2 {
            let id = match c.try_admit("application_open", &bad_args, false) {
                Admission::Execute { exec_id } => exec_id,
                other => panic!("attempt {i} expected Execute, got {other:?}"),
            };
            c.record_failure("application_open", &bad_args);
            c.release(id, 0, false);
        }
        assert!(
            matches!(c.try_admit("application_open", &bad_args, false), Admission::RejectDuplicate { .. }),
            "circuit breaker MUST block 3rd identical failing call"
        );
        // Unrelated valid action STILL executes without restarting SkyDesk!
        c.ensure_healthy_idle();
        let good_id = match c.try_admit("application_open", &json!({"app": "Calculator"}), true) {
            Admission::Execute { exec_id } => exec_id,
            other => panic!("unrelated valid action must NOT be poisoned, got {other:?}"),
        };
        c.release(good_id, 99, true);
        assert!(c.active_summary().is_none());
    }
}
