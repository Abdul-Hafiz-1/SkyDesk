//! Deterministic DAG task planner converting delegated step specifications into validated
//! dependency graphs with automatic worker classification, risk flags, and cycle checks.

use crate::execution::task::{ExecutionTask, StepNode, StepNodeStatus, WorkerKind};
use crate::security::{self, PermissionLevel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StepSpec {
    #[serde(default)]
    pub id: String,
    pub description: String,
    pub tool: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub expected_evidence: String,
    #[serde(default)]
    pub max_retries: Option<u32>,
    #[serde(default)]
    pub requires_approval: Option<bool>,
}

/// Builds validated `StepNode`s from explicit delegated specs and attaches them to `task`.
/// Rejects unknown dependency IDs, self-dependencies, and cycles!
pub fn build_plan_from_specs(task: &mut ExecutionTask, specs: Vec<StepSpec>) -> Result<(), String> {
    if specs.is_empty() {
        return Err("Delegated task plan must contain at least one step.".into());
    }

    let mut nodes = Vec::with_capacity(specs.len());
    let mut seen_ids = HashSet::new();
    for (idx, sp) in specs.into_iter().enumerate() {
        let id = if sp.id.trim().is_empty() {
            format!("s{}", idx + 1)
        } else {
            sp.id.trim().to_string()
        };
        if !seen_ids.insert(id.clone()) {
            return Err(format!("Duplicate step id in DAG plan: '{id}'"));
        }
        let tool_name = sp.tool.trim().to_string();
        if tool_name.is_empty() {
            return Err(format!("Step '{id}' is missing a tool name."));
        }
        let worker = WorkerKind::classify_tool(&tool_name);
        let risk = security::classify_command_risk(&format!("{} {}", tool_name, sp.description));
        let consequential = security::is_consequential_action(&sp.description)
            || matches!(tool_name.as_str(), "move_file" | "close_application")
                && sp.args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
        let destructive = risk == PermissionLevel::ConfirmRequired || consequential;
        let requires_approval = sp.requires_approval.unwrap_or(destructive);

        nodes.push(StepNode {
            id,
            description: sp.description.trim().to_string(),
            tool_name,
            args: if sp.args.is_null() {
                Value::Object(serde_json::Map::new())
            } else {
                sp.args
            },
            worker,
            depends_on: sp.depends_on,
            expected_evidence: sp.expected_evidence,
            status: StepNodeStatus::Pending,
            attempts: 0,
            max_retries: sp.max_retries.unwrap_or(2).clamp(0, 4),
            destructive,
            requires_approval,
            actual_operation: String::new(),
            evidence: String::new(),
            state_changes: Vec::new(),
            error: None,
            verified: false,
            verification_method: String::new(),
            elapsed_ms: 0,
            started_at_ms: None,
            finished_at_ms: None,
            retry_history: Vec::new(),
        });
    }

    validate_dag(&nodes)?;
    task.nodes = nodes;
    task.revision += 1;
    Ok(())
}

/// Validates dependency references and verifies the graph is strictly acyclic (Kahn's algorithm).
pub fn validate_dag(nodes: &[StepNode]) -> Result<(), String> {
    let ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let mut indeg: HashMap<&str, usize> = HashMap::new();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();

    for n in nodes {
        indeg.entry(n.id.as_str()).or_insert(0);
        for dep in &n.depends_on {
            if dep == &n.id {
                return Err(format!("Step '{}' cannot depend on itself.", n.id));
            }
            if !ids.contains(dep.as_str()) {
                return Err(format!("Step '{}' depends on unknown step '{dep}'.", n.id));
            }
            *indeg.entry(n.id.as_str()).or_insert(0) += 1;
            adj.entry(dep.as_str()).or_default().push(n.id.as_str());
        }
    }

    let mut queue: Vec<&str> = indeg
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop() {
        visited += 1;
        if let Some(nexts) = adj.get(u) {
            for &v in nexts {
                if let Some(d) = indeg.get_mut(v) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push(v);
                    }
                }
            }
        }
    }
    if visited != nodes.len() {
        return Err("Delegated task DAG contains a dependency cycle.".into());
    }
    Ok(())
}
