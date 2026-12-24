//! Atomic local persistence for delegated execution tasks (`%LOCALAPPDATA%\SkyDesk\execution_tasks.json`).
//!
//! Ensures tasks survive Gemini disconnects and SkyDesk restarts without ever blindly
//! replaying already-completed operations!

use crate::execution::task::{now_ms, ExecutionState, ExecutionTask, StepNodeStatus};
use crate::settings::data_dir;
use std::fs;
use std::path::PathBuf;

pub const MAX_PERSISTED_TASKS: usize = 25;

pub fn tasks_path() -> PathBuf {
    data_dir().join("execution_tasks.json")
}

pub fn save_tasks(tasks: &[ExecutionTask]) {
    let start = tasks.len().saturating_sub(MAX_PERSISTED_TASKS);
    let slice = &tasks[start..];
    let Ok(json) = serde_json::to_string_pretty(slice) else {
        return;
    };
    let path = tasks_path();
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

/// Loads persisted tasks and safely reconciles any tasks that were active when SkyDesk exited:
/// - Already-`Completed` steps stay `Completed` (NEVER replayed!).
/// - In-flight `Running` / `Recovering` / `Verifying` steps become `Pending` or `NeedsApproval`
///   and the task is placed in `Paused` with `recovered_from_restart = true` so it can be
///   explicitly inspected/resumed against the live desktop!
pub fn load_and_reconcile_tasks(live_desktop_rev: u64) -> Vec<ExecutionTask> {
    let Ok(text) = fs::read_to_string(tasks_path()) else {
        return Vec::new();
    };
    let Ok(mut tasks) = serde_json::from_str::<Vec<ExecutionTask>>(&text) else {
        return Vec::new();
    };
    let now = now_ms();
    for task in &mut tasks {
        if task.state.is_active() {
            task.recovered_from_restart = true;
            task.paused = true;
            task.last_desktop_rev = live_desktop_rev;
            task.updated_at_ms = now;
            task.state = ExecutionState::Paused;
            for node in &mut task.nodes {
                if matches!(
                    node.status,
                    StepNodeStatus::Running | StepNodeStatus::Recovering | StepNodeStatus::Verifying
                ) {
                    if node.destructive {
                        node.status = StepNodeStatus::NeedsApproval;
                        node.error = Some("SkyDesk restarted while destructive step was running; verify state before continuing.".into());
                    } else {
                        node.status = StepNodeStatus::Pending;
                        node.error = Some("Interrupted by restart; re-observe desktop before resuming.".into());
                    }
                }
            }
        }
    }
    tasks
}
