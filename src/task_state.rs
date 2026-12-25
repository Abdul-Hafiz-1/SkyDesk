//! Single authoritative real-time task state shared by:
//! - the execution engine (`agent::runtime`, `execution::orchestrator`, `poll_live`),
//! - the conversational response pipeline (streaming acknowledgement & progress),
//! - and the floating Status Pill (`HudPresentation`).
//!
//! Ownership guarantee:
//! Both the status pill and conversational responses subscribe to this ONE source of truth,
//! so they never contradict each other and never claim completion before verification.

#![allow(dead_code)]

use crate::execution::task::ExecutionState;
use crate::theme::OrbState;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LIST_ITEMS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStage {
    Idle,
    Listening,
    Understanding,
    Thinking,
    Observing,
    Navigating,
    Working,
    Verifying,
    Waiting,
    Recovering,
    Completed,
    Failed,
    Cancelled,
}

impl ExecutionStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Ready",
            Self::Listening => "Listening",
            Self::Understanding => "Understanding",
            Self::Thinking => "Thinking",
            Self::Observing => "Observing",
            Self::Navigating => "Navigating",
            Self::Working => "Working",
            Self::Verifying => "Verifying",
            Self::Waiting => "Waiting",
            Self::Recovering => "Recovering",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Listening => "listening",
            Self::Understanding => "understanding",
            Self::Thinking => "thinking",
            Self::Observing => "observing",
            Self::Navigating => "navigating",
            Self::Working => "working",
            Self::Verifying => "verifying",
            Self::Waiting => "waiting",
            Self::Recovering => "recovering",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Listening
                | Self::Understanding
                | Self::Thinking
                | Self::Observing
                | Self::Navigating
                | Self::Working
                | Self::Verifying
                | Self::Waiting
                | Self::Recovering
        )
    }

    pub fn is_executing(self) -> bool {
        matches!(
            self,
            Self::Understanding
                | Self::Thinking
                | Self::Observing
                | Self::Navigating
                | Self::Working
                | Self::Verifying
                | Self::Waiting
                | Self::Recovering
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// True ONLY when an objective has been verified completed.
    pub fn claims_completion(self) -> bool {
        self == Self::Completed
    }

    /// Direct authoritative mapping from a real tool call name to the execution stage.
    pub fn classify_tool(tool_name: &str) -> Self {
        let low = tool_name.to_lowercase();
        if matches!(
            low.as_str(),
            "capture_screen"
                | "get_active_window"
                | "get_open_windows"
                | "get_desktop_state"
                | "get_desktop_context"
                | "get_desktop_sync_state"
                | "inspect_dialog"
                | "uia_snapshot"
                | "uia_inspect_hierarchy"
                | "uia_inspect_dropdown"
                | "uia_list_scroll_containers"
                | "find_ui_element"
                | "understand_app"
                | "browser_snapshot"
                | "browser_find_element"
                | "browser_list_tabs"
                | "browser_list_accounts"
                | "list_directory"
                | "read_file"
                | "search_files"
                | "get_file_metadata"
                | "get_current_time"
                | "get_weather"
                | "search_web"
                | "fetch_page"
                | "application_resolve"
                | "application_search"
                | "application_list_running"
                | "list_windows"
                | "inspect_window"
                | "get_window_state"
                | "get_window_bounds"
                | "lookup_procedure"
                | "timer_list"
                | "verify_screen_change"
        ) {
            Self::Observing
        } else if low == "research_procedure" {
            Self::Thinking
        } else if matches!(
            low.as_str(),
            "scroll"
                | "scroll_to_element"
                | "uia_scroll_container"
                | "uia_find_and_reveal"
                | "uia_act_in_context"
                | "browser_navigate"
                | "browser_open_tab"
                | "browser_switch_tab"
                | "browser_select_account"
                | "open_url"
                | "open_folder"
                | "switch_application"
                | "application_activate"
                | "restore_window"
                | "focus_window"
                | "maximize_window"
                | "show_desktop"
        ) {
            Self::Navigating
        } else if low.contains("wait") || low == "ask_user" {
            Self::Waiting
        } else {
            Self::Working
        }
    }

    /// Crisp real-time pill subtitle for an actual running tool call.
    pub fn detail_for_tool(tool_name: &str) -> String {
        match tool_name {
            "restore_window" | "focus_window" => "Restoring window…".into(),
            "maximize_window" => "Maximizing window…".into(),
            "minimize_window" => "Minimizing window…".into(),
            "close_window" | "close_application" => "Closing window…".into(),
            "wait_for_window" => "Waiting for window…".into(),
            "list_windows" | "inspect_window" | "get_window_state" | "get_window_bounds" | "understand_app" => {
                "Inspecting application…".into()
            }
            "lookup_procedure" => "Checking saved procedure…".into(),
            "research_procedure" => "Researching procedure…".into(),
            "save_procedure" => "Saving verified procedure…".into(),
            "uia_act_in_context" | "uia_find_and_reveal" | "uia_scroll_container" | "scroll_to_element" | "scroll" => {
                "Navigating application…".into()
            }
            "capture_screen" | "uia_inspect_hierarchy" | "uia_snapshot" => "Inspecting screen…".into(),
            "verify_screen_change" => "Verifying result…".into(),
            other => format!("Running {other}…"),
        }
    }

    pub fn from_exec_state(st: ExecutionState) -> Self {
        match st {
            ExecutionState::Created => Self::Understanding,
            ExecutionState::Understanding => Self::Understanding,
            ExecutionState::Planned => Self::Thinking,
            ExecutionState::Running => Self::Working,
            ExecutionState::Waiting | ExecutionState::Paused | ExecutionState::NeedsUserInput => Self::Waiting,
            ExecutionState::Verifying => Self::Verifying,
            ExecutionState::Recovering => Self::Recovering,
            ExecutionState::Completed => Self::Completed,
            ExecutionState::Failed => Self::Failed,
            ExecutionState::Cancelled => Self::Cancelled,
        }
    }

    pub fn to_orb_state(self) -> OrbState {
        match self {
            Self::Idle => OrbState::Idle,
            Self::Listening => OrbState::Listening,
            Self::Understanding => OrbState::Understanding,
            Self::Thinking => OrbState::Thinking,
            Self::Observing => OrbState::Observing,
            Self::Navigating => OrbState::Navigating,
            Self::Working => OrbState::Working,
            Self::Verifying => OrbState::Verifying,
            Self::Waiting => OrbState::Waiting,
            Self::Recovering => OrbState::Recovering,
            Self::Completed => OrbState::Success,
            Self::Failed => OrbState::Failed,
            Self::Cancelled => OrbState::Cancelled,
        }
    }
}

pub const MAX_RECOVERY_ATTEMPTS: u32 = 3;
pub const RECOVERY_DEADLINE_MS: u128 = 12_000;
const PROGRESS_DEDUP_MS: u128 = 2_500;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryEpisode {
    pub episode_id: u64,
    pub active: bool,
    pub failure_class: String,
    pub reason: String,
    pub next_method: String,
    pub attempts: u32,
    pub started_at_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedTaskSnapshot {
    pub task_id: u64,
    pub revision: u64,
    pub instruction: String,
    pub objective: String,
    pub intended_outcome: String,
    pub stage: ExecutionStage,
    pub detail: String,
    pub source: String,
    pub current_subtask: String,
    pub completed_actions: Vec<String>,
    pub pending_actions: Vec<String>,
    pub current_app: String,
    pub current_target: String,
    pub current_method: String,
    pub expected_result: String,
    pub observed_result: String,
    pub last_observation: String,
    pub last_error: Option<String>,
    pub user_input_needed: Option<String>,
    pub recovery: RecoveryEpisode,
    pub verified: bool,
    pub cancelled: bool,
    pub started_at_ms: u128,
    pub updated_at_ms: u128,
    pub first_response_ms: Option<u64>,
    pub first_action_ms: Option<u64>,
    pub first_verified_ms: Option<u64>,
    pub last_progress_stage: Option<ExecutionStage>,
    pub last_progress_text: String,
    pub last_progress_ms: u128,
}

impl Default for SharedTaskSnapshot {
    fn default() -> Self {
        Self {
            task_id: 0,
            revision: 0,
            instruction: String::new(),
            objective: String::new(),
            intended_outcome: String::new(),
            stage: ExecutionStage::Idle,
            detail: String::new(),
            source: String::new(),
            current_subtask: String::new(),
            completed_actions: Vec::new(),
            pending_actions: Vec::new(),
            current_app: String::new(),
            current_target: String::new(),
            current_method: String::new(),
            expected_result: String::new(),
            observed_result: String::new(),
            last_observation: String::new(),
            last_error: None,
            user_input_needed: None,
            recovery: RecoveryEpisode::default(),
            verified: false,
            cancelled: false,
            started_at_ms: 0,
            updated_at_ms: 0,
            first_response_ms: None,
            first_action_ms: None,
            first_verified_ms: None,
            last_progress_stage: None,
            last_progress_text: String::new(),
            last_progress_ms: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StageEvent {
    pub task_id: u64,
    pub revision: u64,
    pub stage: ExecutionStage,
    pub detail: String,
    pub verified: bool,
    pub timestamp_ms: u128,
}

pub struct SharedTaskState {
    rev: AtomicU64,
    inner: Mutex<SharedTaskSnapshot>,
    subs: Mutex<Vec<Sender<StageEvent>>>,
}

fn is_sender_closed(_s: &Sender<StageEvent>) -> bool {
    // Closed senders are automatically pruned on the next `broadcast()`.
    false
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn push_bounded(vec: &mut Vec<String>, item: String) {
    vec.push(item);
    if vec.len() > MAX_LIST_ITEMS {
        let drop_n = vec.len() - MAX_LIST_ITEMS;
        vec.drain(0..drop_n);
    }
}

impl Default for SharedTaskState {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedTaskState {
    pub fn new() -> Self {
        Self {
            rev: AtomicU64::new(0),
            inner: Mutex::new(SharedTaskSnapshot::default()),
            subs: Mutex::new(Vec::new()),
        }
    }

    pub fn subscribe(&self) -> Receiver<StageEvent> {
        let (tx, rx) = mpsc::channel();
        let mut g = self.subs.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|s| !is_sender_closed(s));
        g.push(tx);
        rx
    }

    fn broadcast(&self, ev: StageEvent) {
        let mut g = self.subs.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|s| s.send(ev.clone()).is_ok());
    }

    pub fn begin_task(&self, task_id: u64, instruction: &str, objective: &str, source: &str) -> u64 {
        let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
        let now = now_ms();
        let ev = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            *g = SharedTaskSnapshot {
                task_id,
                revision: rev,
                instruction: instruction.trim().to_string(),
                objective: objective.trim().to_string(),
                intended_outcome: objective.trim().to_string(),
                stage: ExecutionStage::Understanding,
                detail: "Understanding your request…".to_string(),
                source: source.to_string(),
                started_at_ms: now,
                updated_at_ms: now,
                ..Default::default()
            };
            StageEvent {
                task_id,
                revision: rev,
                stage: g.stage,
                detail: g.detail.clone(),
                verified: false,
                timestamp_ms: now,
            }
        };
        self.broadcast(ev);
        rev
    }

    /// Sets the authoritative stage. Stale task IDs (older than the active task) are ignored.
    pub fn set_stage(&self, task_id: Option<u64>, stage: ExecutionStage, detail: impl Into<String>) -> bool {
        let detail = detail.into();
        let now = now_ms();
        let ev_opt = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tid) = task_id {
                if tid != 0 && g.task_id != 0 && tid < g.task_id {
                    return false;
                }
                if tid != 0 && g.task_id == 0 {
                    g.task_id = tid;
                }
            }
            // Never allow a late non-terminal update to resurrect a cancelled task.
            if g.cancelled && task_id.is_some() && task_id == Some(g.task_id) && !stage.is_terminal() && stage != ExecutionStage::Idle {
                return false;
            }
            // Prevent unverified completion claims!
            let effective_stage = if stage == ExecutionStage::Completed && !g.verified {
                ExecutionStage::Verifying
            } else {
                stage
            };
            if g.stage == effective_stage && g.detail == detail {
                return true;
            }
            if g.recovery.active && effective_stage != ExecutionStage::Recovering {
                g.recovery.active = false;
            }
            let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
            g.revision = rev;
            g.stage = effective_stage;
            g.detail = detail.clone();
            g.updated_at_ms = now;
            if effective_stage == ExecutionStage::Cancelled {
                g.cancelled = true;
            }
            Some(StageEvent {
                task_id: g.task_id,
                revision: rev,
                stage: g.stage,
                detail: g.detail.clone(),
                verified: g.verified,
                timestamp_ms: now,
            })
        };
        if let Some(ev) = ev_opt {
            self.broadcast(ev);
        }
        true
    }

    /// Controlled recovery entry with episode ID, failure classification, attempt cap,
    /// and deadline. Returns `true` if recovery is allowed, or `false` once exhausted
    /// (automatically transitions to `Failed` so the pill never gets stuck on `Recovering`!).
    pub fn enter_recovery(
        &self,
        task_id: Option<u64>,
        failure_class: &str,
        reason: &str,
        next_method: &str,
    ) -> bool {
        let now = now_ms();
        let (allowed, ev) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tid) = task_id {
                if tid != 0 && g.task_id != 0 && tid < g.task_id {
                    return false;
                }
            }
            if g.cancelled {
                return false;
            }
            let same_ep = g.recovery.active && g.recovery.failure_class == failure_class;
            let expired = g.recovery.active && now.saturating_sub(g.recovery.started_at_ms) > RECOVERY_DEADLINE_MS;
            if same_ep && (g.recovery.attempts >= MAX_RECOVERY_ATTEMPTS || expired) {
                let attempts_done = g.recovery.attempts;
                g.recovery.active = false;
                let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
                let msg = format!("Blocked after {attempts_done} recovery attempts ({failure_class}): {reason}");
                g.revision = rev;
                g.stage = ExecutionStage::Failed;
                g.last_error = Some(msg.clone());
                g.detail = msg.clone();
                g.updated_at_ms = now;
                (
                    false,
                    StageEvent {
                        task_id: g.task_id,
                        revision: rev,
                        stage: ExecutionStage::Failed,
                        detail: msg,
                        verified: false,
                        timestamp_ms: now,
                    },
                )
            } else {
                let next_ep = if same_ep { g.recovery.episode_id } else { g.recovery.episode_id + 1 };
                let attempts = if same_ep { g.recovery.attempts + 1 } else { 1 };
                let started_at = if same_ep { g.recovery.started_at_ms } else { now };
                g.recovery = RecoveryEpisode {
                    episode_id: next_ep,
                    active: true,
                    failure_class: failure_class.to_string(),
                    reason: reason.to_string(),
                    next_method: next_method.to_string(),
                    attempts,
                    started_at_ms: started_at,
                };
                let detail = if next_method.trim().is_empty() {
                    format!("{failure_class}; trying another method…")
                } else {
                    format!("{failure_class}; switching to {next_method}…")
                };
                let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
                g.revision = rev;
                g.stage = ExecutionStage::Recovering;
                g.detail = detail.clone();
                g.last_error = Some(reason.to_string());
                g.updated_at_ms = now;
                (
                    true,
                    StageEvent {
                        task_id: g.task_id,
                        revision: rev,
                        stage: ExecutionStage::Recovering,
                        detail,
                        verified: false,
                        timestamp_ms: now,
                    },
                )
            }
        };
        self.broadcast(ev);
        allowed
    }

    pub fn exit_recovery(&self, next_stage: ExecutionStage, detail: impl Into<String>) {
        let _ = self.set_stage(None, next_stage, detail);
    }

    /// Deduplicates repetitive conversational narration inside the same stage so SkyDesk
    /// reports meaningful milestones instead of repeating "I'm filling the name now".
    pub fn should_emit_progress(&self, stage: ExecutionStage, text: &str) -> bool {
        let clean = text.trim();
        if clean.is_empty() {
            return false;
        }
        let now = now_ms();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let same_stage = g.last_progress_stage == Some(stage);
        let same_text = g.last_progress_text.eq_ignore_ascii_case(clean);
        let recent = now.saturating_sub(g.last_progress_ms) < PROGRESS_DEDUP_MS;
        if same_text && recent {
            return false;
        }
        if same_stage && recent && matches!(stage, ExecutionStage::Working | ExecutionStage::Navigating | ExecutionStage::Observing) {
            return false;
        }
        g.last_progress_stage = Some(stage);
        g.last_progress_text = clean.to_string();
        g.last_progress_ms = now;
        true
    }

    pub fn record_observation(&self, obs: impl Into<String>) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.last_observation = obs.into().chars().take(280).collect();
        g.updated_at_ms = now_ms();
    }

    pub fn record_action_completed(&self, action: impl Into<String>, verified: bool) {
        let now = now_ms();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        push_bounded(&mut g.completed_actions, action.into());
        if g.first_action_ms.is_none() && g.started_at_ms > 0 {
            g.first_action_ms = Some(now.saturating_sub(g.started_at_ms) as u64);
        }
        if verified && g.first_verified_ms.is_none() && g.started_at_ms > 0 {
            g.first_verified_ms = Some(now.saturating_duration_since_u128(g.started_at_ms));
        }
        g.updated_at_ms = now;
    }

    pub fn mark_response_started(&self, task_id: u64) {
        let now = now_ms();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (g.task_id == task_id || task_id == 0) && g.first_response_ms.is_none() && g.started_at_ms > 0 {
            g.first_response_ms = Some(now.saturating_sub(g.started_at_ms) as u64);
        }
    }

    pub fn mark_action_started(&self, task_id: u64) {
        let now = now_ms();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (g.task_id == task_id || task_id == 0) && g.first_action_ms.is_none() && g.started_at_ms > 0 {
            g.first_action_ms = Some(now.saturating_sub(g.started_at_ms) as u64);
        }
    }

    pub fn set_pending_actions(&self, pending: Vec<String>) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.pending_actions = pending.into_iter().take(MAX_LIST_ITEMS).collect();
        g.updated_at_ms = now_ms();
    }

    pub fn record_error(&self, err: impl Into<String>) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.last_error = Some(err.into());
        g.updated_at_ms = now_ms();
    }

    pub fn finish_verified(&self, task_id: Option<u64>, detail: impl Into<String>) {
        let detail = detail.into();
        let now = now_ms();
        let ev_opt = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tid) = task_id {
                if tid != 0 && g.task_id != 0 && tid < g.task_id {
                    return;
                }
            }
            if g.cancelled && task_id == Some(g.task_id) {
                return;
            }
            let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
            g.revision = rev;
            g.verified = true;
            g.stage = ExecutionStage::Completed;
            g.detail = detail.clone();
            g.pending_actions.clear();
            g.updated_at_ms = now;
            if g.first_verified_ms.is_none() && g.started_at_ms > 0 {
                g.first_verified_ms = Some(now.saturating_sub(g.started_at_ms) as u64);
            }
            Some(StageEvent {
                task_id: g.task_id,
                revision: rev,
                stage: ExecutionStage::Completed,
                detail,
                verified: true,
                timestamp_ms: now,
            })
        };
        if let Some(ev) = ev_opt {
            self.broadcast(ev);
        }
    }

    pub fn fail(&self, task_id: Option<u64>, reason: impl Into<String>) {
        let reason = reason.into();
        let now = now_ms();
        let ev_opt = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tid) = task_id {
                if tid != 0 && g.task_id != 0 && tid < g.task_id {
                    return;
                }
            }
            let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
            g.revision = rev;
            g.verified = false;
            g.stage = ExecutionStage::Failed;
            g.last_error = Some(reason.clone());
            g.detail = reason.clone();
            g.updated_at_ms = now;
            Some(StageEvent {
                task_id: g.task_id,
                revision: rev,
                stage: ExecutionStage::Failed,
                detail: reason,
                verified: false,
                timestamp_ms: now,
            })
        };
        if let Some(ev) = ev_opt {
            self.broadcast(ev);
        }
    }

    pub fn cancel(&self, task_id: Option<u64>, reason: impl Into<String>) {
        let reason = reason.into();
        let now = now_ms();
        let ev_opt = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tid) = task_id {
                if tid != 0 && g.task_id != 0 && tid < g.task_id {
                    return;
                }
            }
            let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
            g.revision = rev;
            g.cancelled = true;
            g.verified = false;
            g.stage = ExecutionStage::Cancelled;
            g.detail = reason.clone();
            g.pending_actions.clear();
            g.updated_at_ms = now;
            Some(StageEvent {
                task_id: g.task_id,
                revision: rev,
                stage: ExecutionStage::Cancelled,
                detail: reason,
                verified: false,
                timestamp_ms: now,
            })
        };
        if let Some(ev) = ev_opt {
            self.broadcast(ev);
        }
    }

    pub fn reset_idle(&self) {
        let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
        let now = now_ms();
        let ev = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.revision = rev;
            g.stage = ExecutionStage::Idle;
            g.detail.clear();
            g.cancelled = false;
            g.verified = false;
            g.updated_at_ms = now;
            StageEvent {
                task_id: g.task_id,
                revision: rev,
                stage: ExecutionStage::Idle,
                detail: String::new(),
                verified: false,
                timestamp_ms: now,
            }
        };
        self.broadcast(ev);
    }

    pub fn snapshot(&self) -> SharedTaskSnapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn current_stage(&self) -> ExecutionStage {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).stage
    }
}

trait SatDurU128 {
    fn saturating_duration_since_u128(self, earlier: u128) -> u64;
}
impl SatDurU128 for u128 {
    fn saturating_duration_since_u128(self, earlier: u128) -> u64 {
        self.saturating_sub(earlier).min(u64::MAX as u128) as u64
    }
}

/// Ensures conversational progress updates NEVER claim completion before verification
/// and stay truthful to the authoritative `ExecutionStage` shown on the status pill.
pub fn guard_response_consistency(stage: ExecutionStage, verified: bool, text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if stage == ExecutionStage::Completed && verified {
        return trimmed.to_string();
    }
    let low = trimmed.to_lowercase();
    let premature = low.starts_with("done")
        || low.contains("completed successfully")
        || low.contains("is now running")
        || low.contains("timer is running")
        || low.contains("has been completed")
        || low.contains("task finished")
        || low.contains("all done");
    if premature {
        match stage {
            ExecutionStage::Verifying => "Checking the result to confirm it succeeded…".to_string(),
            ExecutionStage::Recovering => "That attempt didn't succeed yet — trying another approach…".to_string(),
            ExecutionStage::Waiting => "Waiting for the application or your approval…".to_string(),
            ExecutionStage::Navigating => "Navigating to the control now…".to_string(),
            ExecutionStage::Observing => "Inspecting the screen state first…".to_string(),
            ExecutionStage::Thinking => "Working out the next step…".to_string(),
            ExecutionStage::Failed => "Could not verify completion.".to_string(),
            ExecutionStage::Cancelled => "Cancelled before completing.".to_string(),
            _ => "Working on that now — I'll confirm once verified.".to_string(),
        }
    } else {
        trimmed.to_string()
    }
}

/// Generates an immediate, truthful, present-progressive acknowledgement while execution
/// starts concurrently. NEVER claims the task is already finished.
pub fn contextual_ack(instruction: &str, stage: ExecutionStage) -> String {
    let clean = instruction.trim();
    let low = clean.to_lowercase();
    if low.contains("timer") {
        return "I'm checking your screen for the timer now…".to_string();
    }
    for prefix in ["open ", "launch ", "start "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let body = clean[prefix.len()..].trim();
            let app = body
                .split(" and ")
                .next()
                .unwrap_or(body)
                .trim();
            let short_app: String = app.chars().take(36).collect();
            if !short_app.is_empty() && rest.contains("search") {
                return format!("I'm opening {short_app} and preparing your search…");
            }
            if !short_app.is_empty() {
                return format!("I'm opening {short_app} now…");
            }
        }
    }
    match stage {
        ExecutionStage::Observing => "I'm looking at your screen now…".to_string(),
        ExecutionStage::Navigating => "I'm navigating there now…".to_string(),
        ExecutionStage::Thinking => "I'm thinking through the next step…".to_string(),
        ExecutionStage::Recovering => "Hit a snag — trying another method…".to_string(),
        ExecutionStage::Verifying => "Checking the result now…".to_string(),
        _ => "On it — looking at your screen and starting now…".to_string(),
    }
}

/// Concise user-facing progress message matching a stage transition (pill <-> chat sync).
pub fn progress_for_stage(stage: ExecutionStage, detail: &str) -> Option<String> {
    let d = detail.trim();
    match stage {
        ExecutionStage::Observing => Some(if d.is_empty() { "Inspecting your screen…".into() } else { d.into() }),
        ExecutionStage::Thinking => Some(if d.is_empty() { "Thinking through the next action…".into() } else { d.into() }),
        ExecutionStage::Navigating => Some(if d.is_empty() { "Navigating to the target…".into() } else { d.into() }),
        ExecutionStage::Working => Some(if d.is_empty() { "Executing action…".into() } else { d.into() }),
        ExecutionStage::Verifying => Some(if d.is_empty() { "Verifying the result…".into() } else { d.into() }),
        ExecutionStage::Waiting => Some(if d.is_empty() { "Waiting…".into() } else { d.into() }),
        ExecutionStage::Recovering => Some(if d.is_empty() { "Trying another approach…".into() } else { d.into() }),
        _ => None,
    }
}

static GLOBAL_TASK_STATE: OnceLock<SharedTaskState> = OnceLock::new();

pub fn global() -> &'static SharedTaskState {
    GLOBAL_TASK_STATE.get_or_init(SharedTaskState::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_thirteen_stages_have_exact_labels_and_orb_mappings() {
        let cases = [
            (ExecutionStage::Idle, "Ready"),
            (ExecutionStage::Listening, "Listening"),
            (ExecutionStage::Understanding, "Understanding"),
            (ExecutionStage::Thinking, "Thinking"),
            (ExecutionStage::Observing, "Observing"),
            (ExecutionStage::Navigating, "Navigating"),
            (ExecutionStage::Working, "Working"),
            (ExecutionStage::Verifying, "Verifying"),
            (ExecutionStage::Waiting, "Waiting"),
            (ExecutionStage::Recovering, "Recovering"),
            (ExecutionStage::Completed, "Completed"),
            (ExecutionStage::Failed, "Failed"),
            (ExecutionStage::Cancelled, "Cancelled"),
        ];
        for (stage, label) in cases {
            assert_eq!(stage.label(), label);
            assert_eq!(stage.to_orb_state().label(), label);
        }
    }

    #[test]
    fn prevents_unverified_completion_and_premature_claims() {
        let st = SharedTaskState::new();
        st.begin_task(1, "Start 5-minute timer", "Start timer", "test");
        // Calling set_stage(Completed) before verification downgrades to Verifying!
        st.set_stage(Some(1), ExecutionStage::Completed, "looks clicked");
        assert_eq!(st.current_stage(), ExecutionStage::Verifying);
        assert!(!st.snapshot().verified);

        let guarded = guard_response_consistency(ExecutionStage::Verifying, false, "Your timer is running!");
        assert!(!guarded.to_lowercase().contains("timer is running"));

        // Only finish_verified flips to Completed + verified=true
        st.finish_verified(Some(1), "5-minute timer confirmed running");
        assert_eq!(st.current_stage(), ExecutionStage::Completed);
        assert!(st.snapshot().verified);
        assert_eq!(
            guard_response_consistency(ExecutionStage::Completed, true, "Your timer is running!"),
            "Your timer is running!"
        );
    }

    #[test]
    fn cancellation_blocks_late_nonterminal_updates_and_stale_tasks() {
        let st = SharedTaskState::new();
        let rx = st.subscribe();
        st.begin_task(2, "Open Brave", "Open Brave", "test");
        st.cancel(Some(2), "Interrupted by user");
        assert_eq!(st.current_stage(), ExecutionStage::Cancelled);
        // Late update from cancelled task 2 must be ignored
        assert!(!st.set_stage(Some(2), ExecutionStage::Working, "late click"));
        assert_eq!(st.current_stage(), ExecutionStage::Cancelled);
        // Starting task 3 supersedes task 2 cleanly
        st.begin_task(3, "Open Notepad", "Open Notepad", "test");
        assert_eq!(st.current_stage(), ExecutionStage::Understanding);
        // Stale update from task 2 ignored
        assert!(!st.set_stage(Some(2), ExecutionStage::Failed, "stale err"));
        assert_eq!(st.snapshot().task_id, 3);

        let mut seen = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            seen.push(ev.stage);
        }
        assert!(seen.contains(&ExecutionStage::Cancelled));
        assert!(seen.contains(&ExecutionStage::Understanding));
    }

    #[test]
    fn tool_classification_routes_to_real_stages() {
        assert_eq!(ExecutionStage::classify_tool("uia_inspect_hierarchy"), ExecutionStage::Observing);
        assert_eq!(ExecutionStage::classify_tool("capture_screen"), ExecutionStage::Observing);
        assert_eq!(ExecutionStage::classify_tool("uia_act_in_context"), ExecutionStage::Navigating);
        assert_eq!(ExecutionStage::classify_tool("scroll"), ExecutionStage::Navigating);
        assert_eq!(ExecutionStage::classify_tool("click"), ExecutionStage::Working);
        assert_eq!(ExecutionStage::classify_tool("type_text"), ExecutionStage::Working);
    }

    #[test]
    fn recovery_episodes_are_bounded_and_clear_on_resume() {
        let st = SharedTaskState::new();
        st.begin_task(10, "Open settings", "Open settings", "test");
        assert!(st.enter_recovery(Some(10), "uia_unavailable", "UIA error", "keyboard"));
        assert_eq!(st.current_stage(), ExecutionStage::Recovering);
        assert!(st.snapshot().recovery.active);
        assert_eq!(st.snapshot().recovery.attempts, 1);

        // Exiting recovery clears active episode immediately
        st.exit_recovery(ExecutionStage::Navigating, "Navigating with keyboard…");
        assert_eq!(st.current_stage(), ExecutionStage::Navigating);
        assert!(!st.snapshot().recovery.active);

        // Repeated identical failures cap at MAX_RECOVERY_ATTEMPTS and transition to Failed
        assert!(st.enter_recovery(Some(10), "target_missing", "not found", "refresh_uia"));
        assert!(st.enter_recovery(Some(10), "target_missing", "not found", "scroll"));
        assert!(st.enter_recovery(Some(10), "target_missing", "not found", "mouse"));
        assert!(!st.enter_recovery(Some(10), "target_missing", "still not found", "none"));
        assert_eq!(st.current_stage(), ExecutionStage::Failed);
        assert!(!st.snapshot().recovery.active);
    }

    #[test]
    fn progress_deduplication_suppresses_repeated_chatter() {
        let st = SharedTaskState::new();
        st.begin_task(11, "Fill form", "Fill form", "test");
        assert!(st.should_emit_progress(ExecutionStage::Working, "Filling out the form…"));
        assert!(!st.should_emit_progress(ExecutionStage::Working, "Filling out the form…"));
        assert!(!st.should_emit_progress(ExecutionStage::Working, "Filling Name field…"));
        // Milestone stage change ALWAYS passes through immediately!
        assert!(st.should_emit_progress(ExecutionStage::Verifying, "Checking form values…"));
    }
}
