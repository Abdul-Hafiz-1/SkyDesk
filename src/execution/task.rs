//! Core delegated task model, validated state machine, and DAG node definitions.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionState {
    Created,
    Understanding,
    Planned,
    Running,
    Waiting,
    Verifying,
    Completed,
    Paused,
    NeedsUserInput,
    Recovering,
    Cancelled,
    Failed,
}

impl ExecutionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Understanding => "understanding",
            Self::Planned => "planned",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
            Self::Paused => "paused",
            Self::NeedsUserInput => "needs_user_input",
            Self::Recovering => "recovering",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Understanding | Self::Planned | Self::Running | Self::Waiting | Self::Verifying | Self::Recovering
        )
    }

    /// Strict validated state-machine transition rules.
    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }
        if self.is_terminal() {
            return false;
        }
        // Any non-terminal state may be cancelled or paused cleanly.
        if matches!(next, Self::Cancelled | Self::Failed) {
            return true;
        }
        match self {
            Self::Created => matches!(next, Self::Understanding | Self::Planned | Self::Paused),
            Self::Understanding => matches!(next, Self::Planned | Self::NeedsUserInput | Self::Paused),
            Self::Planned => matches!(next, Self::Running | Self::Waiting | Self::Paused | Self::NeedsUserInput),
            Self::Running => matches!(
                next,
                Self::Waiting | Self::Verifying | Self::Recovering | Self::Paused | Self::NeedsUserInput | Self::Planned
            ),
            Self::Waiting => matches!(next, Self::Running | Self::Verifying | Self::Recovering | Self::Paused | Self::NeedsUserInput),
            Self::Recovering => matches!(next, Self::Running | Self::Waiting | Self::Verifying | Self::NeedsUserInput | Self::Paused),
            Self::Verifying => matches!(next, Self::Completed | Self::Recovering | Self::Running | Self::NeedsUserInput | Self::Paused),
            Self::Paused => matches!(next, Self::Planned | Self::Running | Self::Waiting | Self::Verifying),
            Self::NeedsUserInput => matches!(next, Self::Planned | Self::Running | Self::Waiting | Self::Paused),
            Self::Completed | Self::Cancelled | Self::Failed => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerKind {
    Windows,
    Browser,
    Filesystem,
    AppProcess,
    Inspection,
}

impl WorkerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Browser => "browser",
            Self::Filesystem => "filesystem",
            Self::AppProcess => "app_process",
            Self::Inspection => "inspection",
        }
    }

    pub fn classify_tool(tool_name: &str) -> Self {
        if tool_name.starts_with("browser_") || tool_name == "open_url" || tool_name == "scroll_to_element" {
            Self::Browser
        } else if matches!(
            tool_name,
            "list_directory"
                | "read_file"
                | "search_files"
                | "get_file_metadata"
                | "create_folder"
                | "copy_file"
                | "move_file"
                | "rename_file"
                | "open_file"
                | "open_folder"
        ) {
            Self::Filesystem
        } else if matches!(
            tool_name,
            "application_open"
                | "application_activate"
                | "application_resolve"
                | "application_search"
                | "application_list_running"
                | "open_application"
                | "close_application"
                | "switch_application"
        ) {
            Self::AppProcess
        } else if matches!(
            tool_name,
            "get_active_window"
                | "get_open_windows"
                | "get_desktop_state"
                | "get_desktop_context"
                | "get_desktop_sync_state"
                | "get_current_time"
                | "get_weather"
                | "search_web"
                | "fetch_page"
                | "inspect_dialog"
                | "uia_snapshot"
                | "find_ui_element"
                | "verify_screen_change"
                | "capture_screen"
        ) {
            Self::Inspection
        } else {
            Self::Windows
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepNodeStatus {
    Pending,
    Ready,
    Running,
    Recovering,
    Verifying,
    Completed,
    Failed,
    Skipped,
    Cancelled,
    NeedsApproval,
}

impl StepNodeStatus {
    pub fn is_done(self) -> bool {
        matches!(self, Self::Completed | Self::Skipped)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryRecord {
    pub attempt: u32,
    pub category: String,
    pub error: String,
    pub strategy: String,
    pub timestamp_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservationRecord {
    pub obs_id: u64,
    pub desktop_revision: u64,
    pub timestamp_ms: u128,
    pub summary: String,
    pub window_title: String,
    pub open_dialogs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepNode {
    pub id: String,
    pub description: String,
    pub tool_name: String,
    #[serde(default)]
    pub args: Value,
    pub worker: WorkerKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub expected_evidence: String,
    pub status: StepNodeStatus,
    pub attempts: u32,
    pub max_retries: u32,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub requires_approval: bool,
    #[serde(default)]
    pub actual_operation: String,
    #[serde(default)]
    pub evidence: String,
    #[serde(default)]
    pub state_changes: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub verification_method: String,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub started_at_ms: Option<u128>,
    #[serde(default)]
    pub finished_at_ms: Option<u128>,
    #[serde(default)]
    pub retry_history: Vec<RetryRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedirectEntry {
    pub timestamp_ms: u128,
    pub instruction: String,
    pub updated_nodes: usize,
    pub preserved_completed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionTask {
    pub id: String,
    pub user_request: String,
    pub objective: String,
    #[serde(default)]
    pub constraints: Vec<String>,
    pub state: ExecutionState,
    #[serde(default)]
    pub nodes: Vec<StepNode>,
    pub created_at_ms: u128,
    pub updated_at_ms: u128,
    pub revision: u64,
    pub desktop_rev_at_plan: u64,
    pub last_desktop_rev: u64,
    pub cancelled: bool,
    pub paused: bool,
    #[serde(default)]
    pub current_app: String,
    #[serde(default)]
    pub observations: Vec<ObservationRecord>,
    #[serde(default)]
    pub redirects: Vec<RedirectEntry>,
    #[serde(default)]
    pub final_summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub approval_needed: Option<String>,
    #[serde(default)]
    pub recovered_from_restart: bool,
}

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

impl ExecutionTask {
    pub fn new(id: impl Into<String>, user_request: impl Into<String>, objective: impl Into<String>, desktop_rev: u64) -> Self {
        let now = now_ms();
        Self {
            id: id.into(),
            user_request: user_request.into(),
            objective: objective.into(),
            constraints: Vec::new(),
            state: ExecutionState::Created,
            nodes: Vec::new(),
            created_at_ms: now,
            updated_at_ms: now,
            revision: 1,
            desktop_rev_at_plan: desktop_rev,
            last_desktop_rev: desktop_rev,
            cancelled: false,
            paused: false,
            current_app: String::new(),
            observations: Vec::new(),
            redirects: Vec::new(),
            final_summary: None,
            error: None,
            approval_needed: None,
            recovered_from_restart: false,
        }
    }

    pub fn transition(&mut self, next: ExecutionState) -> Result<(), String> {
        if !self.state.can_transition_to(next) {
            return Err(format!(
                "Invalid task state transition: {} -> {}",
                self.state.as_str(),
                next.as_str()
            ));
        }
        self.state = next;
        self.updated_at_ms = now_ms();
        self.revision += 1;
        Ok(())
    }

    pub fn push_observation(&mut self, obs: ObservationRecord) {
        self.last_desktop_rev = self.last_desktop_rev.max(obs.desktop_revision);
        if !obs.window_title.is_empty() {
            self.current_app = obs.window_title.clone();
        }
        self.observations.push(obs);
        // Bounded observation history per task (never grows unbounded).
        if self.observations.len() > 24 {
            let drop_n = self.observations.len() - 24;
            self.observations.drain(0..drop_n);
        }
        self.updated_at_ms = now_ms();
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let total = self.nodes.len();
        let completed = self.nodes.iter().filter(|n| n.status == StepNodeStatus::Completed).count();
        let running = self.nodes.iter().filter(|n| matches!(n.status, StepNodeStatus::Running | StepNodeStatus::Recovering | StepNodeStatus::Verifying)).count();
        let failed = self.nodes.iter().filter(|n| n.status == StepNodeStatus::Failed).count();
        (total, completed, running, failed)
    }

    /// Concise, truthful human-readable status (never invents percentages!).
    pub fn concise_status(&self) -> String {
        let (total, completed, running, failed) = self.counts();
        let active_desc = self
            .nodes
            .iter()
            .find(|n| matches!(n.status, StepNodeStatus::Running | StepNodeStatus::Recovering | StepNodeStatus::Verifying))
            .map(|n| format!(" · {}", n.description))
            .unwrap_or_default();
        if total == 0 {
            format!("{}{}", self.state.as_str(), active_desc)
        } else {
            format!(
                "{} ({completed}/{total} verified, {running} active, {failed} failed){active_desc}",
                self.state.as_str()
            )
        }
    }
}
