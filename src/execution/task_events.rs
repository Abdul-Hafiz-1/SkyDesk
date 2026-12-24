//! Bounded structured progress event stream for UI and Gemini Live consumption.
//! Every event reflects real execution — never invented percentages.

use crate::execution::task::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MAX_EVENT_HISTORY: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskEventKind {
    TaskCreated,
    PlanCreated,
    WorkerStarted,
    ActionStarted,
    ActionCompleted,
    ObservationUpdated,
    RecoveryStarted,
    UserInterventionDetected,
    ApprovalRequired,
    TaskPaused,
    TaskResumed,
    TaskRedirected,
    TaskCompleted,
    TaskFailed,
    TaskCancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEvent {
    pub seq: u64,
    pub task_id: String,
    pub kind: TaskEventKind,
    pub step_id: Option<String>,
    pub worker: Option<String>,
    pub message: String,
    pub timestamp_ms: u128,
}

#[derive(Debug, Default)]
pub struct TaskEventBus {
    next_seq: u64,
    history: VecDeque<TaskEvent>,
}

impl TaskEventBus {
    pub fn emit(
        &mut self,
        task_id: impl Into<String>,
        kind: TaskEventKind,
        step_id: Option<String>,
        worker: Option<String>,
        message: impl Into<String>,
    ) -> TaskEvent {
        self.next_seq += 1;
        let ev = TaskEvent {
            seq: self.next_seq,
            task_id: task_id.into(),
            kind,
            step_id,
            worker,
            message: message.into(),
            timestamp_ms: now_ms(),
        };
        if self.history.len() >= MAX_EVENT_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(ev.clone());
        ev
    }

    pub fn since(&self, after_seq: u64, limit: usize) -> Vec<TaskEvent> {
        self.history
            .iter()
            .filter(|e| e.seq > after_seq)
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn for_task(&self, task_id: &str, limit: usize) -> Vec<TaskEvent> {
        let filtered: Vec<&TaskEvent> = self.history.iter().filter(|e| e.task_id == task_id).collect();
        let start = filtered.len().saturating_sub(limit);
        filtered.into_iter().skip(start).cloned().collect()
    }

    pub fn recent(&self, limit: usize) -> Vec<TaskEvent> {
        let start = self.history.len().saturating_sub(limit);
        self.history.iter().skip(start).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.history.len()
    }
}
