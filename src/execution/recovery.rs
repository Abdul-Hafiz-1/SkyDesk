//! Bounded failure recovery strategy engine for delegated DAG steps.
//!
//! Guarantees:
//! - Never repeats an identical failed operation indefinitely.
//! - Refuses automatic retries of destructive/consequential steps without checking partial state.
//! - Detects external user desktop intervention and requires re-observation before acting.

use crate::agent::intent_engine::{classify_failure, FailureCategory};
use crate::execution::task::StepNode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryDecision {
    /// Safe to retry with fresh observation / updated strategy.
    Retry {
        category: String,
        strategy: String,
        backoff_ms: u64,
    },
    /// Stop retrying and ask Gemini (reasoning) to adapt plan or pick another tool.
    EscalateToModel {
        category: String,
        reason: String,
        strategy: String,
    },
    /// Pause and ask the user before proceeding (destructive / approval / ambiguous).
    AskUser {
        category: String,
        reason: String,
    },
    /// Hard failure after exhausting retry budget.
    Abort {
        category: String,
        reason: String,
    },
}

pub fn decide_recovery(node: &StepNode, error_msg: &str) -> RecoveryDecision {
    let cat = classify_failure(error_msg);
    let strategy = cat.recovery_strategy(&node.tool_name).to_string();

    if cat == FailureCategory::PermissionBlocked || node.requires_approval {
        return RecoveryDecision::AskUser {
            category: cat.as_str().into(),
            reason: format!("Step '{}' requires explicit user approval: {error_msg}", node.description),
        };
    }

    // Never blindly retry destructive operations that may have partially succeeded!
    if node.destructive {
        return RecoveryDecision::AskUser {
            category: FailureCategory::PartialSuccess.as_str().into(),
            reason: format!(
                "Destructive step '{}' failed ({error_msg}); refusing blind retry until you confirm state.",
                node.description
            ),
        };
    }

    // Prevent identical failure loops: if the exact same failure message already happened once,
    // escalate immediately instead of hammering the same broken call!
    let repeated_same = node
        .retry_history
        .iter()
        .any(|r| r.error.trim().eq_ignore_ascii_case(error_msg.trim()));
    if repeated_same {
        return RecoveryDecision::EscalateToModel {
            category: cat.as_str().into(),
            reason: format!(
                "Identical failure repeated on '{}' (`{}`); stopping identical retry.",
                node.description, node.tool_name
            ),
            strategy,
        };
    }

    if node.attempts >= node.max_retries {
        return RecoveryDecision::Abort {
            category: cat.as_str().into(),
            reason: format!(
                "Exhausted retry budget ({}/{}) for '{}': {error_msg}",
                node.attempts, node.max_retries, node.description
            ),
        };
    }

    // Fine-grained 14-category reason from adaptive_exec prevents blind retries on disabled/uncertain controls!
    let reason = crate::agent::adaptive_exec::classify_reason(error_msg);
    if reason == crate::agent::adaptive_exec::FailureReason::TargetNotEnabled {
        return RecoveryDecision::Abort {
            category: reason.as_str().into(),
            reason: format!("Control is disabled on '{}': {error_msg}", node.description),
        };
    }
    if reason == crate::agent::adaptive_exec::FailureReason::OutcomeUncertain {
        return RecoveryDecision::AskUser {
            category: reason.as_str().into(),
            reason: format!(
                "Action outcome uncertain on '{}' ({error_msg}); verify state before retrying to avoid duplicate execution.",
                node.description
            ),
        };
    }
    if reason == crate::agent::adaptive_exec::FailureReason::TargetNotVisible {
        return RecoveryDecision::Retry {
            category: reason.as_str().into(),
            strategy: "Scroll container via uia_find_and_reveal / scroll_to_element and re-observe before clicking.".into(),
            backoff_ms: 150,
        };
    }
    if reason.stops_same_method() {
        return RecoveryDecision::EscalateToModel {
            category: reason.as_str().into(),
            reason: format!("{} on '{}': {error_msg}", reason.as_str(), node.description),
            strategy: reason.recovery_action().into(),
        };
    }

    match cat {
        FailureCategory::FocusLost | FailureCategory::Occluded | FailureCategory::Timeout => {
            RecoveryDecision::Retry {
                category: cat.as_str().into(),
                strategy,
                backoff_ms: 250 * (node.attempts.max(1) as u64),
            }
        }
        FailureCategory::Disconnected => RecoveryDecision::Retry {
            category: cat.as_str().into(),
            strategy,
            backoff_ms: 400,
        },
        FailureCategory::TargetNotFound | FailureCategory::WindowClosed | FailureCategory::PartialSuccess => {
            RecoveryDecision::EscalateToModel {
                category: cat.as_str().into(),
                reason: format!("{} on '{}': {error_msg}", cat.as_str(), node.description),
                strategy,
            }
        }
        FailureCategory::Unknown => {
            if node.attempts == 1 {
                RecoveryDecision::Retry {
                    category: cat.as_str().into(),
                    strategy,
                    backoff_ms: 200,
                }
            } else {
                RecoveryDecision::EscalateToModel {
                    category: cat.as_str().into(),
                    reason: error_msg.to_string(),
                    strategy,
                }
            }
        }
        FailureCategory::PermissionBlocked => RecoveryDecision::AskUser {
            category: cat.as_str().into(),
            reason: error_msg.to_string(),
        },
    }
}
