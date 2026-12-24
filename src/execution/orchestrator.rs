//! Independent background `ExecutionOrchestrator` (the local Orgo-equivalent engine).
//!
//! Runs delegated DAG tasks completely independently of Gemini Live's conversational
//! turn loop and the egui UI thread:
//! - Safe concurrent execution across independent workers (e.g. `Filesystem` + `Browser` + `Inspection`).
//! - Strict resource serialization on conflicting desktop inputs (`ForegroundInput`).
//! - Real-time `desktop_state` revision monitoring & external-intervention reconciliation.
//! - Bounded retries, failure isolation, evidence-based verification, and atomic persistence.
//! - Immediate cancellation, pause/resume, and mid-task redirection preserving completed work!

use crate::desktop_state;
use crate::diagnostics;
use crate::execution::planner::{self, StepSpec};
use crate::execution::recovery::{self, RecoveryDecision};
use crate::execution::resource_manager::{self, ResourceKey};
use crate::execution::scheduler;
use crate::execution::task::{now_ms, ExecutionState, ExecutionTask, ObservationRecord, RetryRecord, StepNodeStatus};
use crate::execution::task_events::{TaskEvent, TaskEventBus, TaskEventKind};
use crate::execution::task_state;
use crate::execution::verification;
use crate::execution::worker::{self, WorkerExecOptions, WorkerResult};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

const MAX_PARALLEL_WORKERS: usize = 4;

struct TaskControls {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

struct OrchestratorInner {
    tasks: Vec<ExecutionTask>,
    events: TaskEventBus,
    controls: HashMap<String, TaskControls>,
    persist: bool,
}

pub struct ExecutionOrchestrator {
    next_id: AtomicU64,
    inner: Arc<Mutex<OrchestratorInner>>,
}

impl ExecutionOrchestrator {
    pub fn new(load_persisted: bool) -> Self {
        let initial_tasks = if load_persisted {
            task_state::load_and_reconcile_tasks(desktop_state::current_revision())
        } else {
            Vec::new()
        };
        let next_num = initial_tasks.len() as u64 + 1;
        Self {
            next_id: AtomicU64::new(next_num),
            inner: Arc::new(Mutex::new(OrchestratorInner {
                tasks: initial_tasks,
                events: TaskEventBus::default(),
                controls: HashMap::new(),
                persist: load_persisted,
            })),
        }
    }

    fn alloc_id(&self) -> String {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("task_{n:04}")
    }

    /// Creates, validates, persists, and launches a delegated DAG task on its own background
    /// coordinator thread — returns immediately without blocking Gemini Live or egui!
    pub fn delegate_task(
        &self,
        user_request: String,
        objective: String,
        constraints: Vec<String>,
        specs: Vec<StepSpec>,
        opts: WorkerExecOptions,
    ) -> Result<String, String> {
        let id = self.alloc_id();
        let desktop_rev = desktop_state::current_revision();
        let mut task = ExecutionTask::new(&id, user_request, &objective, desktop_rev);
        task.constraints = constraints;
        task.transition(ExecutionState::Understanding)?;
        planner::build_plan_from_specs(&mut task, specs)?;
        task.transition(ExecutionState::Planned)?;
        task.current_app = crate::win::foreground_window_title();

        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let step_count = task.nodes.len();

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.events.emit(&id, TaskEventKind::TaskCreated, None, None, format!("Created delegated task: {objective}"));
            g.events.emit(&id, TaskEventKind::PlanCreated, None, None, format!("Validated DAG plan with {step_count} steps"));
            g.controls.insert(
                id.clone(),
                TaskControls {
                    cancel: cancel.clone(),
                    pause: pause.clone(),
                },
            );
            g.tasks.push(task);
            if g.persist { task_state::save_tasks(&g.tasks); }
        }

        diagnostics::record(0, "exec_delegate", true, format!("{id} ({step_count} steps): {objective}"));

        let inner_arc = self.inner.clone();
        let tid = id.clone();
        thread::Builder::new()
            .name(format!("skydesk-exec-{tid}"))
            .spawn(move || run_task_coordinator(inner_arc, tid, opts, cancel, pause))
            .map_err(|e| format!("Failed to spawn execution coordinator: {e}"))?;

        Ok(id)
    }

    pub fn get_task(&self, task_id: &str) -> Option<ExecutionTask> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tasks.iter().find(|t| t.id == task_id).cloned()
    }

    pub fn active_task(&self) -> Option<ExecutionTask> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tasks
            .iter()
            .rev()
            .find(|t| t.state.is_active() || t.state == ExecutionState::Paused || t.state == ExecutionState::NeedsUserInput)
            .cloned()
    }

    pub fn list_tasks(&self, limit: usize) -> Vec<ExecutionTask> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let start = g.tasks.len().saturating_sub(limit);
        g.tasks.iter().skip(start).cloned().collect()
    }

    pub fn recent_events(&self, after_seq: u64, limit: usize) -> Vec<TaskEvent> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.events.since(after_seq, limit)
    }

    pub fn task_events(&self, task_id: &str, limit: usize) -> Vec<TaskEvent> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.events.for_task(task_id, limit)
    }

    pub fn pause_task(&self, task_id: &str) -> Result<String, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ctrl) = g.controls.get(task_id) {
            ctrl.pause.store(true, Ordering::Relaxed);
        }
        let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) else {
            return Err(format!("Task '{task_id}' not found."));
        };
        if t.state.is_terminal() {
            return Err(format!("Task '{task_id}' is already {}.", t.state.as_str()));
        }
        t.paused = true;
        let _ = t.transition(ExecutionState::Paused);
        let msg = format!("Paused task '{task_id}'.");
        g.events.emit(task_id, TaskEventKind::TaskPaused, None, None, &msg);
        if g.persist { task_state::save_tasks(&g.tasks); }
        Ok(msg)
    }

    pub fn resume_task(&self, task_id: &str, approve_pending: bool) -> Result<String, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ctrl) = g.controls.get(task_id) {
            ctrl.pause.store(false, Ordering::Relaxed);
        }
        let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) else {
            return Err(format!("Task '{task_id}' not found."));
        };
        if t.state.is_terminal() {
            return Err(format!("Task '{task_id}' is already {}.", t.state.as_str()));
        }
        if approve_pending {
            for n in &mut t.nodes {
                if n.status == StepNodeStatus::NeedsApproval || n.requires_approval {
                    n.requires_approval = false;
                    if n.status == StepNodeStatus::NeedsApproval {
                        n.status = StepNodeStatus::Pending;
                    }
                }
            }
            t.approval_needed = None;
        }
        t.paused = false;
        let _ = t.transition(ExecutionState::Running);
        let msg = format!("Resumed task '{task_id}'.");
        g.events.emit(task_id, TaskEventKind::TaskResumed, None, None, &msg);
        if g.persist { task_state::save_tasks(&g.tasks); }
        Ok(msg)
    }

    pub fn cancel_task(&self, task_id: &str, reason: &str) -> Result<String, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ctrl) = g.controls.get(task_id) {
            ctrl.cancel.store(true, Ordering::Relaxed);
            ctrl.pause.store(false, Ordering::Relaxed);
        }
        let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) else {
            return Err(format!("Task '{task_id}' not found."));
        };
        t.cancelled = true;
        t.paused = false;
        for n in &mut t.nodes {
            if matches!(n.status, StepNodeStatus::Pending | StepNodeStatus::Ready | StepNodeStatus::NeedsApproval) {
                n.status = StepNodeStatus::Cancelled;
            }
        }
        if !t.state.is_terminal() {
            let _ = t.transition(ExecutionState::Cancelled);
        }
        t.error = Some(reason.to_string());
        let msg = format!("Cancelled task '{task_id}': {reason}");
        g.events.emit(task_id, TaskEventKind::TaskCancelled, None, None, &msg);
        if g.persist { task_state::save_tasks(&g.tasks); }
        Ok(msg)
    }

    pub fn cancel_all(&self, reason: &str) {
        let ids: Vec<String> = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.tasks
                .iter()
                .filter(|t| !t.state.is_terminal())
                .map(|t| t.id.clone())
                .collect()
        };
        for id in ids {
            let _ = self.cancel_task(&id, reason);
        }
    }

    /// Redirects an active task in-place: preserves already-`Completed` steps and updates
    /// only pending/unstarted steps matching `new_specs` (e.g. "Actually use Edge, not Chrome").
    pub fn redirect_task(
        &self,
        task_id: &str,
        instruction: &str,
        new_pending_specs: Vec<StepSpec>,
    ) -> Result<Value, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) else {
            return Err(format!("Task '{task_id}' not found."));
        };
        if t.state.is_terminal() {
            return Err(format!("Task '{task_id}' is already {}; cannot redirect.", t.state.as_str()));
        }

        let preserved: Vec<_> = t
            .nodes
            .iter()
            .filter(|n| matches!(n.status, StepNodeStatus::Completed | StepNodeStatus::Skipped))
            .cloned()
            .collect();
        let preserved_count = preserved.len();

        let mut replacement = ExecutionTask::new(&t.id, &t.user_request, &t.objective, desktop_state::current_revision());
        planner::build_plan_from_specs(&mut replacement, new_pending_specs)?;
        let updated_count = replacement.nodes.len();

        // Keep completed nodes untouched + append updated pending nodes.
        let mut merged = preserved;
        merged.extend(replacement.nodes);
        t.nodes = merged;
        t.objective = format!("{} [redirected: {}]", t.objective, instruction.trim());
        t.redirects.push(crate::execution::task::RedirectEntry {
            timestamp_ms: now_ms(),
            instruction: instruction.trim().to_string(),
            updated_nodes: updated_count,
            preserved_completed: preserved_count,
        });
        t.revision += 1;
        t.updated_at_ms = now_ms();
        let status_str = t.concise_status();
        g.events.emit(
            task_id,
            TaskEventKind::TaskRedirected,
            None,
            None,
            format!("Redirected ({preserved_count} verified step(s) kept, {updated_count} updated): {instruction}"),
        );
        if g.persist { task_state::save_tasks(&g.tasks); }
        Ok(json!({
            "ok": true,
            "task_id": task_id,
            "preserved_completed": preserved_count,
            "updated_nodes": updated_count,
            "status": status_str,
        }))
    }

    /// Captures a fresh live desktop observation synchronized against `DesktopStateManager`
    /// and attaches it to `task_id` (if given).
    pub fn request_observation(&self, task_id: Option<&str>) -> Value {
        let snap = desktop_state::sync_now("execution_observation");
        let obs_id = crate::screen_perception::next_observation_id();
        let rec = ObservationRecord {
            obs_id,
            desktop_revision: snap.state_revision,
            timestamp_ms: now_ms(),
            summary: format!(
                "fg='{}' wins={} dlgs={} last_event={}",
                snap.foreground_title, snap.visible_window_count, snap.open_dialog_count, snap.last_event
            ),
            window_title: snap.foreground_title.clone(),
            open_dialogs: snap.open_dialog_count,
        };
        if let Some(tid) = task_id {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = g.tasks.iter_mut().find(|t| t.id == tid) {
                t.push_observation(rec.clone());
                g.events.emit(tid, TaskEventKind::ObservationUpdated, None, None, &rec.summary);
                if g.persist { task_state::save_tasks(&g.tasks); }
            }
        }
        json!({
            "ok": true,
            "obs_id": obs_id,
            "desktop": snap,
            "summary": rec.summary,
        })
    }

    /// Audits actual verification evidence across every node in a task — never trusts status blindly.
    pub fn verify_task_result(&self, task_id: &str) -> Result<Value, String> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = g.tasks.iter().find(|t| t.id == task_id) else {
            return Err(format!("Task '{task_id}' not found."));
        };
        let verified_count = t.nodes.iter().filter(|n| n.verified).count();
        let total = t.nodes.len();
        let unverified: Vec<String> = t
            .nodes
            .iter()
            .filter(|n| !n.verified)
            .map(|n| format!("{}: {} ({})", n.id, n.description, n.verification_method))
            .collect();
        let all_verified = total > 0 && verified_count == total;
        Ok(json!({
            "ok": true,
            "task_id": t.id,
            "state": t.state.as_str(),
            "all_verified": all_verified,
            "verified_steps": verified_count,
            "total_steps": total,
            "unverified_steps": unverified,
            "summary": t.concise_status(),
            "desktop_rev": desktop_state::current_revision(),
        }))
    }
}

struct WorkerOutcome {
    node_idx: usize,
    node_id: String,
    resources: HashSet<ResourceKey>,
    result: WorkerResult,
}

fn run_task_coordinator(
    inner: Arc<Mutex<OrchestratorInner>>,
    task_id: String,
    opts: WorkerExecOptions,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
) {
    let (res_tx, res_rx) = mpsc::channel::<WorkerOutcome>();
    let mut held_resources: HashSet<ResourceKey> = HashSet::new();
    let mut in_flight: usize = 0;
    let mut last_seen_desktop_rev = desktop_state::current_revision();

    {
        let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) {
            let _ = t.transition(ExecutionState::Running);
            if g.persist { task_state::save_tasks(&g.tasks); }
        }
    }

    loop {
        if cancel.load(Ordering::Relaxed) || crate::security::is_killed() {
            let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) {
                t.cancelled = true;
                for n in &mut t.nodes {
                    if matches!(n.status, StepNodeStatus::Pending | StepNodeStatus::Ready | StepNodeStatus::NeedsApproval) {
                        n.status = StepNodeStatus::Cancelled;
                    }
                }
                if !t.state.is_terminal() {
                    let _ = t.transition(ExecutionState::Cancelled);
                }
                g.events.emit(&task_id, TaskEventKind::TaskCancelled, None, None, "Cancelled by user/safety gate.");
                task_state::save_tasks(&g.tasks);
            }
            break;
        }

        // Detect external user desktop interaction via WinEventHook revision bumps!
        let cur_rev = desktop_state::current_revision();
        if cur_rev > last_seen_desktop_rev {
            let snap = desktop_state::snapshot();
            last_seen_desktop_rev = cur_rev;
            let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) {
                if !t.state.is_terminal() && snap.last_user_interaction_ms > 0 && in_flight == 0 {
                    let obs_id = crate::screen_perception::next_observation_id();
                    t.push_observation(ObservationRecord {
                        obs_id,
                        desktop_revision: cur_rev,
                        timestamp_ms: now_ms(),
                        summary: format!("External change: {} (fg='{}')", snap.last_event, snap.foreground_title),
                        window_title: snap.foreground_title.clone(),
                        open_dialogs: snap.open_dialog_count,
                    });
                    g.events.emit(
                        &task_id,
                        TaskEventKind::UserInterventionDetected,
                        None,
                        None,
                        format!("Detected desktop change ({}) — re-synchronized rev={cur_rev}.", snap.last_event),
                    );
                }
            }
        }

        // Process any completed worker outcomes immediately.
        while let Ok(done) = res_rx.try_recv() {
            in_flight = in_flight.saturating_sub(1);
            for k in &done.resources {
                held_resources.remove(k);
            }
            let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut need_escalation: Option<String> = None;
            let mut pending_event: Option<(TaskEventKind, Option<String>, Option<String>, String)> = None;
            let mut sleep_ms: u64 = 0;
            if let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) {
                if let Some(node) = t.nodes.get_mut(done.node_idx) {
                    node.actual_operation = done.result.actual_operation.clone();
                    node.elapsed_ms = done.result.elapsed_ms;
                    node.finished_at_ms = Some(now_ms());
                    node.state_changes = done.result.state_changes.clone();
                    node.evidence = done.result.evidence.clone();

                    let ver = verification::verify_worker_result(
                        &node.tool_name,
                        &node.args,
                        &node.expected_evidence,
                        &done.result,
                    );
                    node.verification_method = ver.method.clone();
                    node.verified = ver.verified;

                    if done.result.ok && ver.verified {
                        node.status = StepNodeStatus::Completed;
                        node.error = None;
                        pending_event = Some((
                            TaskEventKind::ActionCompleted,
                            Some(done.node_id.clone()),
                            Some(done.result.worker.as_str().into()),
                            format!("Verified {}: {}", done.node_id, node.description),
                        ));
                    } else if done.result.ok && !ver.verified {
                        let err_msg = ver.detail.clone();
                        node.error = Some(err_msg.clone());
                        node.status = StepNodeStatus::Failed;
                        pending_event = Some((
                            TaskEventKind::ActionCompleted,
                            Some(done.node_id.clone()),
                            Some(done.result.worker.as_str().into()),
                            format!("Unverified {}: {err_msg}", done.node_id),
                        ));
                    } else {
                        let err_msg = done.result.error.clone().unwrap_or_else(|| "Unknown worker failure".into());
                        let decision = recovery::decide_recovery(node, &err_msg);
                        match decision {
                            RecoveryDecision::Retry { category, strategy, backoff_ms } => {
                                node.retry_history.push(RetryRecord {
                                    attempt: node.attempts,
                                    category: category.clone(),
                                    error: err_msg.clone(),
                                    strategy: strategy.clone(),
                                    timestamp_ms: now_ms(),
                                });
                                node.status = StepNodeStatus::Pending;
                                node.error = Some(err_msg);
                                let _ = t.transition(ExecutionState::Recovering);
                                pending_event = Some((
                                    TaskEventKind::RecoveryStarted,
                                    Some(done.node_id.clone()),
                                    Some(done.result.worker.as_str().into()),
                                    format!("Recovering ({category}, backoff {backoff_ms}ms): {strategy}"),
                                ));
                                sleep_ms = backoff_ms.min(800);
                            }
                            RecoveryDecision::AskUser { reason, .. } => {
                                node.status = StepNodeStatus::NeedsApproval;
                                node.error = Some(reason.clone());
                                t.approval_needed = Some(reason.clone());
                                need_escalation = Some(reason.clone());
                                let _ = t.transition(ExecutionState::NeedsUserInput);
                                pending_event = Some((
                                    TaskEventKind::ApprovalRequired,
                                    Some(done.node_id.clone()),
                                    None,
                                    reason,
                                ));
                            }
                            RecoveryDecision::EscalateToModel { reason, strategy, .. } => {
                                node.retry_history.push(RetryRecord {
                                    attempt: node.attempts,
                                    category: "escalate".into(),
                                    error: err_msg.clone(),
                                    strategy,
                                    timestamp_ms: now_ms(),
                                });
                                node.status = StepNodeStatus::Failed;
                                node.error = Some(reason.clone());
                                need_escalation = Some(reason);
                            }
                            RecoveryDecision::Abort { reason, .. } => {
                                node.status = StepNodeStatus::Failed;
                                node.error = Some(reason.clone());
                                need_escalation = Some(reason);
                            }
                        }
                    }
                }
                if let Some(msg) = need_escalation {
                    t.error = Some(msg);
                }
                if let Some((kind, sid, wkr, msg)) = pending_event {
                    g.events.emit(&task_id, kind, sid, wkr, msg);
                }
                if g.persist { task_state::save_tasks(&g.tasks); }
            }
            drop(g);
            if sleep_ms > 0 {
                thread::sleep(Duration::from_millis(sleep_ms));
            }
        }

        if pause.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(40));
            continue;
        }

        // Schedule next parallel safe batch of ready DAG nodes.
        let mut spawned_any = false;
        let finished_now = {
            let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(t) = g.tasks.iter_mut().find(|t| t.id == task_id) else {
                break;
            };
            if t.state.is_terminal() {
                break;
            }
            let sel = scheduler::select_next_batch(&t.nodes, &held_resources, MAX_PARALLEL_WORKERS.saturating_sub(in_flight));

            if sel.all_done && in_flight == 0 {
                let _ = t.transition(ExecutionState::Verifying);
                let all_verified = t.nodes.iter().all(|n| n.verified);
                if all_verified {
                    let _ = t.transition(ExecutionState::Completed);
                    let summary = format!("Completed and verified all {} step(s).", t.nodes.len());
                    t.final_summary = Some(summary.clone());
                    g.events.emit(&task_id, TaskEventKind::TaskCompleted, None, None, summary);
                } else {
                    let _ = t.transition(ExecutionState::Failed);
                    let msg = "Some steps finished without verifiable evidence.".to_string();
                    t.error = Some(msg.clone());
                    g.events.emit(&task_id, TaskEventKind::TaskFailed, None, None, msg);
                }
                if g.persist { task_state::save_tasks(&g.tasks); }
                true
            } else if sel.has_failed && in_flight == 0 && sel.to_start.is_empty() {
                let _ = t.transition(ExecutionState::Failed);
                let msg = t.error.clone().unwrap_or_else(|| "One or more required steps failed.".into());
                g.events.emit(&task_id, TaskEventKind::TaskFailed, None, None, msg);
                if g.persist { task_state::save_tasks(&g.tasks); }
                true
            } else if let Some(approval_step) = sel.awaiting_approval.filter(|_| in_flight == 0 && sel.to_start.is_empty()) {
                if let Some(n) = t.nodes.iter_mut().find(|n| n.id == approval_step) {
                    n.status = StepNodeStatus::NeedsApproval;
                    let msg = format!("Approval required for step '{}' ({})", n.description, n.tool_name);
                    t.approval_needed = Some(msg.clone());
                    let _ = t.transition(ExecutionState::NeedsUserInput);
                    g.events.emit(&task_id, TaskEventKind::ApprovalRequired, Some(approval_step), None, msg);
                    if g.persist { task_state::save_tasks(&g.tasks); }
                }
                false
            } else {
                if !sel.to_start.is_empty() && t.state != ExecutionState::Running {
                    let _ = t.transition(ExecutionState::Running);
                }
                let mut batch = Vec::new();
                let mut start_events = Vec::new();
                for idx in sel.to_start {
                    let node = &mut t.nodes[idx];
                    let resources = resource_manager::required_resources(node);
                    held_resources.extend(resources.clone());
                    node.status = StepNodeStatus::Running;
                    node.attempts += 1;
                    node.started_at_ms = Some(now_ms());
                    let node_clone = node.clone();
                    start_events.push((
                        TaskEventKind::WorkerStarted,
                        Some(node_clone.id.clone()),
                        Some(node_clone.worker.as_str().into()),
                        format!("Starting {}: {}", node_clone.worker.as_str(), node_clone.description),
                    ));
                    start_events.push((
                        TaskEventKind::ActionStarted,
                        Some(node_clone.id.clone()),
                        Some(node_clone.worker.as_str().into()),
                        format!("Running `{}`", node_clone.tool_name),
                    ));
                    batch.push((idx, resources, node_clone));
                }
                for (kind, sid, wkr, msg) in start_events {
                    g.events.emit(&task_id, kind, sid, wkr, msg);
                }
                if !batch.is_empty() {
                    if g.persist { task_state::save_tasks(&g.tasks); }
                    spawned_any = true;
                }
                for (idx, resources, node_clone) in batch {
                    in_flight += 1;
                    let tx = res_tx.clone();
                    let cancel_w = cancel.clone();
                    let opts_w = opts.clone();
                    let tid_w = task_id.clone();
                    thread::spawn(move || {
                        let result = worker::execute_node(&tid_w, &node_clone, &opts_w, &cancel_w);
                        let _ = tx.send(WorkerOutcome {
                            node_idx: idx,
                            node_id: node_clone.id,
                            resources,
                            result,
                        });
                    });
                }
                false
            }
        };

        if finished_now {
            break;
        }
        if !spawned_any {
            thread::sleep(Duration::from_millis(25));
        }
    }

    // Update desktop rev marker after task concludes.
    let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
    g.controls.remove(&task_id);
}

static GLOBAL_ORCH: OnceLock<ExecutionOrchestrator> = OnceLock::new();

pub fn global() -> &'static ExecutionOrchestrator {
    GLOBAL_ORCH.get_or_init(|| ExecutionOrchestrator::new(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::planner::validate_dag;
    use crate::execution::task::ExecutionState;

    #[test]
    fn validates_state_machine_transitions_and_dag_cycles() {
        assert!(ExecutionState::Created.can_transition_to(ExecutionState::Understanding));
        assert!(ExecutionState::Running.can_transition_to(ExecutionState::Verifying));
        assert!(ExecutionState::Verifying.can_transition_to(ExecutionState::Completed));
        assert!(!ExecutionState::Completed.can_transition_to(ExecutionState::Running));
        assert!(!ExecutionState::Cancelled.can_transition_to(ExecutionState::Running));

        // Cycle detection
        let mut t = ExecutionTask::new("cyc", "req", "obj", 1);
        let err = planner::build_plan_from_specs(
            &mut t,
            vec![
                StepSpec {
                    id: "a".into(),
                    description: "step A".into(),
                    tool: "get_current_time".into(),
                    args: json!({}),
                    depends_on: vec!["b".into()],
                    expected_evidence: "".into(),
                    max_retries: None,
                    requires_approval: None,
                },
                StepSpec {
                    id: "b".into(),
                    description: "step B".into(),
                    tool: "get_current_time".into(),
                    args: json!({}),
                    depends_on: vec!["a".into()],
                    expected_evidence: "".into(),
                    max_retries: None,
                    requires_approval: None,
                },
            ],
        );
        assert!(err.is_err(), "DAG cycle must be rejected");
        assert!(validate_dag(&[]).is_ok());
    }

    #[test]
    fn executes_parallel_independent_read_only_nodes_and_respects_deps() {
        let orch = ExecutionOrchestrator::new(false);
        let specs = vec![
            StepSpec {
                id: "time".into(),
                description: "Read local clock".into(),
                tool: "get_current_time".into(),
                args: json!({}),
                depends_on: vec![],
                expected_evidence: "timestamp".into(),
                max_retries: Some(1),
                requires_approval: Some(false),
            },
            StepSpec {
                id: "dir".into(),
                description: "Inspect temp directory".into(),
                tool: "list_directory".into(),
                args: json!({"path": std::env::temp_dir().to_string_lossy().to_string()}),
                depends_on: vec![],
                expected_evidence: "entries".into(),
                max_retries: Some(1),
                requires_approval: Some(false),
            },
            StepSpec {
                id: "wins".into(),
                description: "Check active windows after parallel checks".into(),
                tool: "get_open_windows".into(),
                args: json!({}),
                depends_on: vec!["time".into(), "dir".into()],
                expected_evidence: "windows".into(),
                max_retries: Some(1),
                requires_approval: Some(false),
            },
        ];

        let tid = orch
            .delegate_task(
                "Inspect clock and temp dir then windows".into(),
                "Parallel inspection test".into(),
                vec![],
                specs,
                WorkerExecOptions::default(),
            )
            .expect("delegate ok");

        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        let mut final_task = None;
        while std::time::Instant::now() < deadline {
            if let Some(t) = orch.get_task(&tid) {
                if t.state.is_terminal() {
                    final_task = Some(t);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(25));
        }

        let t = final_task.expect("task must complete within timeout");
        assert_eq!(t.state, ExecutionState::Completed, "task failed: {:?}", t.error);
        assert!(t.nodes.iter().all(|n| n.verified), "all nodes must be verified");
        let evs = orch.task_events(&tid, 50);
        assert!(evs.iter().any(|e| e.kind == TaskEventKind::TaskCompleted));
        // Dependent node started strictly after both prerequisites finished.
        let end_time = t.nodes.iter().find(|n| n.id == "time").unwrap().finished_at_ms.unwrap();
        let end_dir = t.nodes.iter().find(|n| n.id == "dir").unwrap().finished_at_ms.unwrap();
        let start_wins = t.nodes.iter().find(|n| n.id == "wins").unwrap().started_at_ms.unwrap();
        assert!(start_wins >= end_time && start_wins >= end_dir);
    }

    #[test]
    fn resource_manager_serializes_foreground_but_parallelizes_browser_and_fs() {
        let mut nodes = vec![];
        let mut t = ExecutionTask::new("rm", "r", "o", 1);
        planner::build_plan_from_specs(
            &mut t,
            vec![
                StepSpec {
                    id: "fs".into(),
                    description: "Create folder".into(),
                    tool: "create_folder".into(),
                    args: json!({"path": "C:/temp/a"}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: None,
                    requires_approval: Some(false),
                },
                StepSpec {
                    id: "cdp".into(),
                    description: "Open browser tab".into(),
                    tool: "browser_open_tab".into(),
                    args: json!({"url": "https://flutter.dev"}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: None,
                    requires_approval: Some(false),
                },
                StepSpec {
                    id: "w1".into(),
                    description: "Click one".into(),
                    tool: "click".into(),
                    args: json!({"label": "OK"}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: None,
                    requires_approval: Some(false),
                },
                StepSpec {
                    id: "w2".into(),
                    description: "Click two".into(),
                    tool: "click".into(),
                    args: json!({"label": "Cancel"}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: None,
                    requires_approval: Some(false),
                },
            ],
        )
        .unwrap();
        nodes.append(&mut t.nodes);
        let sel = scheduler::select_next_batch(&nodes, &HashSet::new(), 4);
        // fs, cdp, and w1 run in parallel — w2 is serialized behind w1's ForegroundInput lock!
        assert_eq!(sel.to_start.len(), 3);
        assert!(sel.to_start.contains(&0));
        assert!(sel.to_start.contains(&1));
        assert!(sel.to_start.contains(&2));
        assert!(!sel.to_start.contains(&3));
    }

    #[test]
    fn supports_pause_redirect_preserving_completed_and_cancel() {
        let orch = ExecutionOrchestrator::new(false);
        let tid = orch
            .delegate_task(
                "Multi-step redirect".into(),
                "Open browser and inspect".into(),
                vec![],
                vec![StepSpec {
                    id: "clock".into(),
                    description: "Read clock".into(),
                    tool: "get_current_time".into(),
                    args: json!({}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: Some(1),
                    requires_approval: Some(false),
                }],
                WorkerExecOptions::default(),
            )
            .unwrap();
        let dl1 = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < dl1 {
            if orch.get_task(&tid).is_some_and(|t| t.state.is_terminal()) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let done_task = orch.get_task(&tid).unwrap();
        assert_eq!(done_task.state, ExecutionState::Completed);

        // Create a task awaiting approval so we can safely test pause -> redirect -> cancel!
        let tid2 = orch
            .delegate_task(
                "Risky workflow".into(),
                "Needs approval step".into(),
                vec![],
                vec![StepSpec {
                    id: "gate".into(),
                    description: "Delete important file".into(),
                    tool: "move_file".into(),
                    args: json!({"src": "a", "dst": "b", "force": true}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: Some(0),
                    requires_approval: Some(true),
                }],
                WorkerExecOptions::default(),
            )
            .unwrap();
        let dl2 = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < dl2 {
            if orch.get_task(&tid2).is_some_and(|t| t.state == ExecutionState::NeedsUserInput) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(orch.get_task(&tid2).unwrap().state, ExecutionState::NeedsUserInput);

        orch.pause_task(&tid2).unwrap();
        assert_eq!(orch.get_task(&tid2).unwrap().state, ExecutionState::Paused);

        let redir = orch
            .redirect_task(
                &tid2,
                "Switch to checking local clock instead",
                vec![StepSpec {
                    id: "safe".into(),
                    description: "Read clock safely".into(),
                    tool: "get_current_time".into(),
                    args: json!({}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: Some(1),
                    requires_approval: Some(false),
                }],
            )
            .unwrap();
        assert_eq!(redir["updated_nodes"], 1);
        orch.cancel_task(&tid2, "User said stop").unwrap();
        assert_eq!(orch.get_task(&tid2).unwrap().state, ExecutionState::Cancelled);
    }

    #[test]
    fn recovery_never_retries_destructive_or_identical_failures() {
        let mut t = ExecutionTask::new("rec", "r", "o", 1);
        planner::build_plan_from_specs(
            &mut t,
            vec![
                StepSpec {
                    id: "d".into(),
                    description: "Delete critical data".into(),
                    tool: "close_application".into(),
                    args: json!({"force": true}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: Some(3),
                    requires_approval: Some(false),
                },
                StepSpec {
                    id: "n".into(),
                    description: "Click item".into(),
                    tool: "click".into(),
                    args: json!({"label": "Missing"}),
                    depends_on: vec![],
                    expected_evidence: "".into(),
                    max_retries: Some(3),
                    requires_approval: Some(false),
                },
            ],
        )
        .unwrap();
        t.nodes[0].destructive = true;
        assert!(matches!(
            recovery::decide_recovery(&t.nodes[0], "exit 1"),
            RecoveryDecision::AskUser { .. }
        ));
        t.nodes[1].attempts = 1;
        t.nodes[1].retry_history.push(RetryRecord {
            attempt: 1,
            category: "unknown".into(),
            error: "launch failed: missing dll".into(),
            strategy: "retry".into(),
            timestamp_ms: 0,
        });
        assert!(matches!(
            recovery::decide_recovery(&t.nodes[1], "launch failed: missing dll"),
            RecoveryDecision::EscalateToModel { .. }
        ));
    }
}
