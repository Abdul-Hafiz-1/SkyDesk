//! Resource-aware DAG scheduler.
//! Selects all ready nodes whose dependencies are `Completed`/`Skipped` AND whose
//! exclusive resource locks do not conflict with currently running or selected nodes.

use crate::execution::resource_manager::{self, ResourceKey};
use crate::execution::task::{StepNode, StepNodeStatus};
use std::collections::HashSet;

pub struct ScheduleSelection {
    /// Indices into `nodes` safe to start concurrently right now.
    pub to_start: Vec<usize>,
    /// True if all nodes reached a terminal state (`Completed`/`Skipped`).
    pub all_done: bool,
    /// True if any node failed permanently (blocking dependents).
    pub has_failed: bool,
    /// True if a pending node is waiting for user approval.
    pub awaiting_approval: Option<String>,
}

pub fn select_next_batch(
    nodes: &[StepNode],
    held_resources: &HashSet<ResourceKey>,
    max_parallel: usize,
) -> ScheduleSelection {
    let mut all_done = true;
    let mut has_failed = false;
    let mut awaiting_approval = None;
    let mut to_start = Vec::new();
    let mut planned_resources = held_resources.clone();

    for (idx, node) in nodes.iter().enumerate() {
        match node.status {
            StepNodeStatus::Completed | StepNodeStatus::Skipped => continue,
            StepNodeStatus::Failed | StepNodeStatus::Cancelled => {
                all_done = false;
                has_failed = true;
                continue;
            }
            StepNodeStatus::NeedsApproval => {
                all_done = false;
                if awaiting_approval.is_none() {
                    awaiting_approval = Some(node.id.clone());
                }
                continue;
            }
            StepNodeStatus::Running | StepNodeStatus::Recovering | StepNodeStatus::Verifying => {
                all_done = false;
                continue;
            }
            StepNodeStatus::Pending | StepNodeStatus::Ready => {
                all_done = false;
            }
        }

        // Check dependencies satisfied.
        let deps_ok = node.depends_on.iter().all(|dep_id| {
            nodes
                .iter()
                .find(|d| &d.id == dep_id)
                .is_some_and(|d| d.status.is_done())
        });
        if !deps_ok {
            continue;
        }

        if node.requires_approval {
            awaiting_approval = Some(node.id.clone());
            continue;
        }

        if to_start.len() >= max_parallel {
            continue;
        }

        let needed = resource_manager::required_resources(node);
        if !resource_manager::conflicts(&planned_resources, &needed) {
            planned_resources.extend(needed);
            to_start.push(idx);
        }
    }

    ScheduleSelection {
        to_start,
        all_done,
        has_failed,
        awaiting_approval,
    }
}
