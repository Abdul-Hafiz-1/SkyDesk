//! High-level bidirectional delegation protocol between Gemini Live / Agent Runtime
//! and the independent local `ExecutionOrchestrator`.
//!
//! Exposes the 9 canonical delegation operations:
//! - `delegate_task`
//! - `get_task_status`
//! - `get_task_progress`
//! - `pause_task`
//! - `resume_task`
//! - `cancel_task`
//! - `redirect_task`
//! - `request_observation`
//! - `verify_task_result`

use crate::execution::orchestrator;
use crate::execution::planner::StepSpec;
use crate::execution::worker::WorkerExecOptions;
use serde_json::{json, Value};

pub fn is_delegation_tool(name: &str) -> bool {
    matches!(
        name,
        "delegate_task"
            | "get_task_status"
            | "get_task_progress"
            | "pause_task"
            | "resume_task"
            | "cancel_task"
            | "redirect_task"
            | "request_observation"
            | "verify_task_result"
    )
}

pub fn execute_delegation_tool(
    name: &str,
    args: &Value,
    opts: WorkerExecOptions,
) -> Result<Value, String> {
    let orch = orchestrator::global();
    match name {
        "delegate_task" => {
            let objective = args
                .get("objective")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if objective.is_empty() {
                return Err("delegate_task requires a non-empty `objective`.".into());
            }
            let user_request = args
                .get("user_request")
                .and_then(|v| v.as_str())
                .unwrap_or(&objective)
                .to_string();
            let constraints: Vec<String> = args
                .get("constraints")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let raw_steps = args
                .get("steps")
                .cloned()
                .ok_or_else(|| "delegate_task requires a `steps` array describing the DAG workflow.".to_string())?;
            let specs: Vec<StepSpec> = serde_json::from_value(raw_steps)
                .map_err(|e| format!("Invalid `steps` schema in delegate_task: {e}"))?;

            let tid = orch.delegate_task(user_request, objective.clone(), constraints, specs, opts)?;
            Ok(json!({
                "ok": true,
                "task_id": tid,
                "state": "planned",
                "objective": objective,
                "message": "Delegated to local execution engine. Workers are running independently; Gemini remains free for conversation and supervision.",
            }))
        }
        "get_task_status" => {
            let task = if let Some(tid) = args.get("task_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                orch.get_task(tid)
            } else {
                orch.active_task()
            };
            let Some(t) = task else {
                return Ok(json!({"ok": true, "active": false, "message": "No active delegated task."}));
            };
            let steps: Vec<Value> = t
                .nodes
                .iter()
                .map(|n| {
                    json!({
                        "id": n.id,
                        "description": n.description,
                        "tool": n.tool_name,
                        "worker": n.worker.as_str(),
                        "status": n.status,
                        "verified": n.verified,
                        "verification_method": n.verification_method,
                        "attempts": n.attempts,
                        "error": n.error,
                    })
                })
                .collect();
            Ok(json!({
                "ok": true,
                "active": !t.state.is_terminal(),
                "task_id": t.id,
                "state": t.state.as_str(),
                "objective": t.objective,
                "summary": t.concise_status(),
                "current_app": t.current_app,
                "approval_needed": t.approval_needed,
                "error": t.error,
                "steps": steps,
            }))
        }
        "get_task_progress" => {
            let after_seq = args.get("after_seq").and_then(|v| v.as_u64()).unwrap_or(0);
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(15).clamp(1, 50) as usize;
            let events = if let Some(tid) = args.get("task_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                orch.task_events(tid, limit)
            } else {
                orch.recent_events(after_seq, limit)
            };
            let last_seq = events.last().map(|e| e.seq).unwrap_or(after_seq);
            Ok(json!({
                "ok": true,
                "last_seq": last_seq,
                "events": events,
            }))
        }
        "pause_task" => {
            let tid = resolve_target_task_id(args)?;
            let msg = orch.pause_task(&tid)?;
            Ok(json!({"ok": true, "task_id": tid, "state": "paused", "message": msg}))
        }
        "resume_task" => {
            let tid = resolve_target_task_id(args)?;
            let approve = args.get("approve_pending").and_then(|v| v.as_bool()).unwrap_or(false);
            let msg = orch.resume_task(&tid, approve)?;
            Ok(json!({"ok": true, "task_id": tid, "state": "running", "message": msg}))
        }
        "cancel_task" => {
            let tid = resolve_target_task_id(args)?;
            let reason = args.get("reason").and_then(|v| v.as_str()).unwrap_or("Cancelled by user");
            let msg = orch.cancel_task(&tid, reason)?;
            Ok(json!({"ok": true, "task_id": tid, "state": "cancelled", "message": msg}))
        }
        "redirect_task" => {
            let tid = resolve_target_task_id(args)?;
            let instruction = args
                .get("instruction")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let raw_steps = args
                .get("steps")
                .cloned()
                .ok_or_else(|| "redirect_task requires updated `steps` for remaining work.".to_string())?;
            let specs: Vec<StepSpec> = serde_json::from_value(raw_steps)
                .map_err(|e| format!("Invalid `steps` schema in redirect_task: {e}"))?;
            orch.redirect_task(&tid, &instruction, specs)
        }
        "request_observation" => {
            let tid = args.get("task_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            Ok(orch.request_observation(tid))
        }
        "verify_task_result" => {
            let tid = resolve_target_task_id(args)?;
            orch.verify_task_result(&tid)
        }
        _ => Err(format!("Unknown delegation tool: {name}")),
    }
}

fn resolve_target_task_id(args: &Value) -> Result<String, String> {
    if let Some(tid) = args.get("task_id").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        return Ok(tid.trim().to_string());
    }
    orchestrator::global()
        .active_task()
        .map(|t| t.id)
        .ok_or_else(|| "No active delegated task found.".into())
}
