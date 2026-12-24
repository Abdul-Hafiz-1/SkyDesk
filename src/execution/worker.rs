//! Structured worker execution contract wrapping existing SkyDesk automation modules.
//!
//! Zero duplicated automation logic: every worker delegates directly to the real
//! existing Win32 / UIA / CDP / Filesystem / AppRegistry implementations in `agent::tools`.

use crate::agent::tools::{self, ToolCall};
use crate::execution::task::{StepNode, WorkerKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerResult {
    pub worker: WorkerKind,
    pub requested_operation: String,
    pub actual_operation: String,
    pub ok: bool,
    pub verified: bool,
    pub tier: String,
    pub moved_physical_cursor: bool,
    pub evidence: String,
    pub items: Vec<String>,
    pub state_changes: Vec<String>,
    pub error: Option<String>,
    pub requires_further_verification: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct WorkerExecOptions {
    pub cursor_speed: String,
    pub typing_mode: String,
    pub typing_delay_ms: u64,
    pub scroll_default_notches: i32,
    pub auto_approve_low_risk: bool,
}

impl Default for WorkerExecOptions {
    fn default() -> Self {
        Self {
            cursor_speed: "balanced".into(),
            typing_mode: "natural".into(),
            typing_delay_ms: 18,
            scroll_default_notches: 1,
            auto_approve_low_risk: false,
        }
    }
}

/// Dispatches a DAG `StepNode` to its matching real SkyDesk worker implementation.
pub fn execute_node(
    task_id: &str,
    node: &StepNode,
    opts: &WorkerExecOptions,
    cancel: &AtomicBool,
) -> WorkerResult {
    let t0 = Instant::now();
    let worker = node.worker;
    let call = ToolCall {
        id: format!("{task_id}:{}", node.id),
        name: node.tool_name.clone(),
        arguments: normalize_args_for_worker(worker, &node.tool_name, &node.args),
    };

    let corr_id = crate::diagnostics::new_correlation_id();
    let contained = crate::error::run_contained(
        &format!("worker:{}:{}", worker.as_str(), node.tool_name),
        corr_id,
        crate::error::FailureClass::WorkerProcessError,
        || {
            Ok(tools::execute_tool_with_opts(
                &call,
                &opts.cursor_speed,
                &opts.typing_mode,
                opts.typing_delay_ms,
                opts.scroll_default_notches,
                cancel,
                opts.auto_approve_low_risk,
            ))
        },
    );

    let res = match contained {
        Ok(r) => r,
        Err(err) => {
            return WorkerResult {
                worker,
                requested_operation: node.description.clone(),
                actual_operation: format!("{}:{} (contained)", worker.as_str(), node.tool_name),
                ok: false,
                verified: false,
                tier: "contained_error".into(),
                moved_physical_cursor: false,
                evidence: String::new(),
                items: Vec::new(),
                state_changes: Vec::new(),
                error: Some(err.display_short()),
                requires_further_verification: false,
                elapsed_ms: t0.elapsed().as_millis() as u64,
            };
        }
    };

    let mut state_changes = Vec::new();
    if res.ok {
        match worker {
            WorkerKind::AppProcess if matches!(node.tool_name.as_str(), "application_open" | "open_application" | "application_activate") => {
                state_changes.push("foreground_or_app_window_updated".into());
            }
            WorkerKind::Browser if node.tool_name.starts_with("browser_") || node.tool_name == "open_url" => {
                state_changes.push("browser_state_updated".into());
            }
            WorkerKind::Filesystem if matches!(node.tool_name.as_str(), "create_folder" | "copy_file" | "move_file" | "rename_file") => {
                state_changes.push("filesystem_updated".into());
            }
            WorkerKind::Windows => {
                state_changes.push("desktop_input_or_window_updated".into());
            }
            _ => {}
        }
    }

    let requires_further_verification = res.ok && !res.verified;
    let error = if res.ok { None } else { Some(res.output.clone()) };
    let actual_op = format!("{}:{} ({})", worker.as_str(), node.tool_name, res.tier);

    WorkerResult {
        worker,
        requested_operation: node.description.clone(),
        actual_operation: actual_op,
        ok: res.ok,
        verified: res.verified,
        tier: res.tier,
        moved_physical_cursor: res.moved_physical_cursor,
        evidence: res.output,
        items: res.items,
        state_changes,
        error,
        requires_further_verification,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }
}

fn normalize_args_for_worker(_worker: WorkerKind, _tool_name: &str, args: &Value) -> Value {
    if args.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        args.clone()
    }
}
