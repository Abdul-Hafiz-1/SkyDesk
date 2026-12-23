//! Persistent, application-side task ledger and planner independent of LLM responses.
//! Tracks objective, ordered steps, status (`pending`/`executing`/`completed`/`failed`/`blocked`),
//! attempt counts, expected postconditions, and actual verification results.
//! Saved to `%LOCALAPPDATA%\SkyDesk\task_ledger.json`.

#![allow(dead_code)]

use crate::security::PermissionLevel;
use crate::settings::data_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Executing,
    Completed,
    Failed,
    Blocked,
}

impl StepStatus {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::Executing => "◐",
            Self::Completed => "✓",
            Self::Failed => "✗",
            Self::Blocked => "⊘",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Executing => "executing",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskStep {
    pub id: u32,
    pub description: String,
    pub expected_postcondition: String,
    pub status: StepStatus,
    pub attempts: u32,
    #[serde(default)]
    pub last_observation: String,
    #[serde(default)]
    pub verification_result: String,
    #[serde(default)]
    pub risk: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskLedger {
    pub objective: String,
    pub active_app: String,
    pub created_secs: u64,
    pub updated_secs: u64,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub provided_values: Vec<(String, String)>,
    #[serde(default)]
    pub steps: Vec<TaskStep>,
    #[serde(default)]
    pub finished: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub blocker: Option<String>,
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn ledger_path() -> PathBuf {
    data_dir().join("task_ledger.json")
}

impl TaskLedger {
    pub fn new(objective: &str) -> Self {
        let now = epoch_secs();
        Self {
            objective: objective.trim().to_string(),
            active_app: String::new(),
            created_secs: now,
            updated_secs: now,
            constraints: Vec::new(),
            provided_values: Vec::new(),
            steps: Vec::new(),
            finished: false,
            paused: false,
            blocker: None,
        }
    }

    pub fn load() -> Option<Self> {
        let text = fs::read_to_string(ledger_path()).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(ledger_path(), json);
        }
    }

    pub fn add_step(&mut self, description: &str, expected_postcondition: &str, risk: PermissionLevel) -> u32 {
        let id = self.steps.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        self.updated_secs = epoch_secs();
        self.steps.push(TaskStep {
            id,
            description: description.trim().to_string(),
            expected_postcondition: expected_postcondition.trim().to_string(),
            status: StepStatus::Pending,
            attempts: 0,
            last_observation: String::new(),
            verification_result: String::new(),
            risk: match risk {
                PermissionLevel::ConfirmRequired => "confirm_required".to_string(),
                _ => "low".to_string(),
            },
        });
        id
    }

    pub fn replace_plan(&mut self, steps: Vec<(String, String, bool)>) {
        self.steps.clear();
        for (desc, post, risky) in steps {
            let p = if risky {
                PermissionLevel::ConfirmRequired
            } else {
                PermissionLevel::LowRisk
            };
            self.add_step(&desc, &post, p);
        }
        self.finished = false;
        self.blocker = None;
        self.updated_secs = epoch_secs();
    }

    pub fn mark_executing(&mut self, step_id: u32) -> bool {
        if let Some(s) = self.steps.iter_mut().find(|s| s.id == step_id) {
            s.status = StepStatus::Executing;
            s.attempts += 1;
            self.updated_secs = epoch_secs();
            true
        } else {
            false
        }
    }

    /// Strict verification gate: refuses to mark `Completed` unless `verified == true`
    /// (prevents marking a step done merely because a tool call was sent!).
    pub fn record_step_outcome(&mut self, step_id: u32, ok: bool, verified: bool, obs: &str, ver: &str) -> bool {
        let Some(s) = self.steps.iter_mut().find(|s| s.id == step_id) else {
            return false;
        };
        s.last_observation = obs.chars().take(240).collect();
        s.verification_result = ver.chars().take(180).collect();
        s.status = if ok && verified {
            StepStatus::Completed
        } else if ok {
            // Action ran, not independently verified yet — leave pending/blocked rather than falsely claiming complete!
            StepStatus::Pending
        } else {
            StepStatus::Failed
        };
        self.updated_secs = epoch_secs();
        true
    }

    pub fn mark_blocked(&mut self, step_id: u32, reason: &str) -> bool {
        if let Some(s) = self.steps.iter_mut().find(|s| s.id == step_id) {
            s.status = StepStatus::Blocked;
            s.verification_result = reason.chars().take(180).collect();
            self.blocker = Some(reason.to_string());
            self.updated_secs = epoch_secs();
            true
        } else {
            false
        }
    }

    pub fn completed_count(&self) -> usize {
        self.steps.iter().filter(|s| s.status == StepStatus::Completed).count()
    }

    pub fn remaining_count(&self) -> usize {
        self.steps.iter().filter(|s| s.status != StepStatus::Completed).count()
    }

    pub fn all_completed(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|s| s.status == StepStatus::Completed)
    }

    pub fn current_step(&self) -> Option<&TaskStep> {
        self.steps
            .iter()
            .find(|s| s.status == StepStatus::Executing)
            .or_else(|| self.steps.iter().find(|s| s.status == StepStatus::Pending))
    }

    /// Compact ledger view injected into EVERY agent reasoning iteration.
    pub fn format_for_prompt(&self) -> String {
        let mut out = format!("TASK LEDGER\nObjective: {}\n", self.objective);
        if !self.active_app.is_empty() {
            out.push_str(&format!("Active app: {}\n", self.active_app));
        }
        if !self.constraints.is_empty() {
            out.push_str(&format!("Constraints: {}\n", self.constraints.join("; ")));
        }
        if !self.provided_values.is_empty() {
            let pairs: Vec<String> = self
                .provided_values
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            out.push_str(&format!("Known user values: {}\n", pairs.join(", ")));
        }
        if self.steps.is_empty() {
            out.push_str("Steps: (none yet — call `plan_task` for multi-step requests)\n");
        } else {
            out.push_str(&format!(
                "Progress: {}/{} verified complete\n",
                self.completed_count(),
                self.steps.len()
            ));
            for s in &self.steps {
                out.push_str(&format!(
                    "  {} [{}] #{} {} (expected: {}){}\n",
                    s.status.symbol(),
                    s.status.label(),
                    s.id,
                    s.description,
                    s.expected_postcondition,
                    if s.verification_result.is_empty() {
                        String::new()
                    } else {
                        format!(" | check: {}", s.verification_result)
                    }
                ));
            }
        }
        if let Some(b) = &self.blocker {
            out.push_str(&format!("Blocker: {b}\n"));
        }
        out
    }

    pub fn format_for_ui(&self) -> String {
        if self.objective.is_empty() && self.steps.is_empty() {
            return "No active task plan yet.\n\nGive SkyDesk a multi-step instruction (e.g. \"Inspect this form and fill all my details\") to track verified progress here.".to_string();
        }
        let mut out = format!("OBJECTIVE: {}\n", self.objective);
        if !self.active_app.is_empty() {
            out.push_str(&format!("APP: {}\n", self.active_app));
        }
        out.push_str(&format!(
            "STATUS: {}/{} verified complete{}{}\n",
            self.completed_count(),
            self.steps.len(),
            if self.paused { " · PAUSED" } else { "" },
            if self.finished { " · DONE" } else { "" }
        ));
        out.push_str("────────────────────────────────────────────\n");
        for s in &self.steps {
            out.push_str(&format!(
                "{} #{:<2} [{}] {}\n",
                s.status.symbol(),
                s.id,
                s.status.label(),
                s.description
            ));
            if !s.expected_postcondition.is_empty() {
                out.push_str(&format!("      expect: {}\n", s.expected_postcondition));
            }
            if !s.verification_result.is_empty() {
                out.push_str(&format!("      verify: {}\n", s.verification_result));
            }
        }
        if let Some(b) = &self.blocker {
            out.push_str(&format!("\nBLOCKER: {b}\n"));
        }
        out
    }

    /// Honest final summary derived strictly from verified ledger state.
    pub fn honest_summary(&self) -> String {
        if self.steps.is_empty() {
            return String::new();
        }
        let done = self.completed_count();
        let total = self.steps.len();
        let unfinished: Vec<String> = self
            .steps
            .iter()
            .filter(|s| s.status != StepStatus::Completed)
            .map(|s| format!("#{} {} ({})", s.id, s.description, s.status.label()))
            .collect();
        if unfinished.is_empty() {
            format!("All {total}/{total} planned steps completed and verified.")
        } else {
            format!(
                "Verified {done}/{total} step(s). Unfinished: {}.",
                unfinished.join("; ")
            )
        }
    }
}

/// Detects repeated identical actions and stale-observation retries so the agent
/// never loops blindly on a failing click or clicks a folder 3–4 times before the frame updates.
#[derive(Debug, Default)]
pub struct LoopGuard {
    recent: Vec<(String, bool, u64)>, // (signature, ok, obs_id)
}

impl LoopGuard {
    /// Returns `true` if the exact same `(tool, args)` signature has already failed twice,
    /// been repeated `max_same` times, or is retried on the SAME stale observation ID.
    pub fn should_block(&mut self, signature: &str, max_same: usize) -> bool {
        let fails = self.recent.iter().filter(|(s, ok, _)| s == signature && !*ok).count();
        let total = self.recent.iter().rev().take(4).filter(|(s, _, _)| s == signature).count();
        fails >= 2 || total >= max_same
    }

    pub fn should_block_with_obs(&mut self, signature: &str, obs_id: u64, max_same: usize) -> bool {
        if obs_id > 0 {
            if let Some((_, _, prev_obs)) = self.recent.iter().rev().find(|(s, _, _)| s == signature) {
                if *prev_obs == obs_id {
                    return true; // Stale observation — require fresh screenshot/UIA before retry!
                }
            }
        }
        self.should_block(signature, max_same)
    }

    pub fn record(&mut self, signature: String, ok: bool) {
        self.record_with_obs(signature, ok, 0);
    }

    pub fn record_with_obs(&mut self, signature: String, ok: bool, obs_id: u64) {
        self.recent.push((signature, ok, obs_id));
        if self.recent.len() > 24 {
            self.recent.remove(0);
        }
    }
}

/// Explicit interaction tier reported on every action result (never claims semantic when moving physical mouse!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionTier {
    BrowserSemantic, // Tier 1 — CDP DOM, zero physical mouse movement
    WindowsUia,      // Tier 2 — UIA control patterns, zero physical mouse movement
    SharedPointer,   // Tier 3 — coordinate input, moves physical pointer
    Local,           // non-pointer local tool / info tool
}

impl InteractionTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BrowserSemantic => "browser_semantic",
            Self::WindowsUia => "windows_uia",
            Self::SharedPointer => "shared_pointer",
            Self::Local => "local",
        }
    }

    pub fn moves_physical_cursor(self) -> bool {
        self == Self::SharedPointer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_verification_gate_and_persists_json() {
        let mut ledger = TaskLedger::new("Fill registration form");
        let s1 = ledger.add_step("Inspect form", "Form fields enumerated", PermissionLevel::LowRisk);
        let s2 = ledger.add_step("Fill fields", "All required values match", PermissionLevel::LowRisk);

        // Action ran (ok=true) WITHOUT verification (verified=false) must NOT complete the step!
        ledger.mark_executing(s1);
        ledger.record_step_outcome(s1, true, false, "sent", "unverified");
        assert_eq!(ledger.completed_count(), 0);
        assert!(!ledger.all_completed());

        // Verified outcome completes the step.
        ledger.record_step_outcome(s1, true, true, "5 fields", "enumerated");
        assert_eq!(ledger.completed_count(), 1);
        assert!(!ledger.all_completed());

        ledger.mark_blocked(s2, "Missing phone number");
        let summary = ledger.honest_summary();
        assert!(summary.contains("1/2"));
        assert!(summary.contains("Fill fields"));

        let json = serde_json::to_string(&ledger).unwrap();
        let rt: TaskLedger = serde_json::from_str(&json).unwrap();
        assert_eq!(rt.objective, "Fill registration form");
        assert_eq!(rt.steps.len(), 2);
        assert_eq!(rt.steps[1].status, StepStatus::Blocked);
    }

    #[test]
    fn loop_guard_blocks_repeated_failed_actions() {
        let mut g = LoopGuard::default();
        assert!(!g.should_block("click:bad", 3));
        g.record("click:bad".into(), false);
        assert!(!g.should_block("click:bad", 3));
        g.record("click:bad".into(), false);
        assert!(g.should_block("click:bad", 3));

        // Stale observation rejection: retrying on same obs_id MUST be blocked until fresh frame arrives!
        let mut g2 = LoopGuard::default();
        g2.record_with_obs("click:folder".into(), true, 7);
        assert!(g2.should_block_with_obs("click:folder", 7, 3), "stale obs_id must block");
        assert!(!g2.should_block_with_obs("click:folder", 8, 3), "fresh obs_id allows next attempt");
    }

    #[test]
    fn interaction_tier_reports_physical_cursor_honestly() {
        assert!(!InteractionTier::BrowserSemantic.moves_physical_cursor());
        assert!(!InteractionTier::WindowsUia.moves_physical_cursor());
        assert!(InteractionTier::SharedPointer.moves_physical_cursor());
        assert!(!InteractionTier::Local.moves_physical_cursor());
    }
}
