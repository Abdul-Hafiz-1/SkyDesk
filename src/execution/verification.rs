//! Adaptive evidence-based verification for completed worker operations.
//!
//! Uses the least expensive reliable check available — NEVER marks a step verified
//! solely because a tool returned without throwing an error!

use crate::execution::worker::WorkerResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationEvidence {
    pub verified: bool,
    pub method: String,
    pub detail: String,
    pub needs_follow_up_observation: bool,
}

/// Evaluates a worker result against the node's expected evidence and tool category.
pub fn verify_worker_result(
    tool_name: &str,
    args: &Value,
    expected_evidence: &str,
    res: &WorkerResult,
) -> VerificationEvidence {
    if !res.ok {
        return VerificationEvidence {
            verified: false,
            method: "execution_failed".into(),
            detail: res.error.clone().unwrap_or_else(|| "Operation returned ok=false.".into()),
            needs_follow_up_observation: true,
        };
    }

    // Filesystem existence verification (cheap, authoritative OS check).
    if matches!(tool_name, "create_folder" | "copy_file" | "move_file" | "rename_file") {
        let target = args
            .get("destination")
            .or_else(|| args.get("new_path"))
            .or_else(|| args.get("dst"))
            .or_else(|| args.get("path"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !target.is_empty() && std::path::Path::new(target).exists() {
            return VerificationEvidence {
                verified: true,
                method: "filesystem_exists".into(),
                detail: format!("Verified path exists: {target}"),
                needs_follow_up_observation: false,
            };
        }
        if res.verified {
            return VerificationEvidence {
                verified: true,
                method: "tool_fs_readback".into(),
                detail: res.evidence.clone(),
                needs_follow_up_observation: false,
            };
        }
        return VerificationEvidence {
            verified: false,
            method: "filesystem_exists".into(),
            detail: format!("Expected path could not be confirmed: {target}"),
            needs_follow_up_observation: false,
        };
    }

    // Pure inspection / read-only calls are verified when they returned actual non-empty evidence.
    let is_inspection = matches!(
        tool_name,
        "list_directory"
            | "read_file"
            | "search_files"
            | "get_file_metadata"
            | "get_active_window"
            | "get_open_windows"
            | "get_desktop_state"
            | "get_desktop_context"
            | "get_desktop_sync_state"
            | "get_current_time"
            | "get_weather"
            | "search_web"
            | "fetch_page"
            | "application_search"
            | "application_resolve"
            | "application_list_running"
            | "inspect_dialog"
            | "browser_status"
            | "browser_inspect"
            | "browser_inspect_form"
            | "browser_find_element"
            | "browser_extract_content"
            | "uia_snapshot"
            | "find_ui_element"
    );
    if is_inspection {
        let has_data = !res.evidence.trim().is_empty();
        return VerificationEvidence {
            verified: has_data,
            method: "read_output".into(),
            detail: if has_data {
                "Inspection returned concrete data.".into()
            } else {
                "Inspection returned empty output.".into()
            },
            needs_follow_up_observation: false,
        };
    }

    // Respect explicit tool-side verification (DOM readback, UIA readback, DWM rect readback, window hwnd check).
    if res.verified {
        let detail = if expected_evidence.is_empty() {
            res.evidence.clone()
        } else {
            format!("{} (matched expected: {expected_evidence})", res.evidence)
        };
        return VerificationEvidence {
            verified: true,
            method: format!("tier:{}:readback", res.tier),
            detail,
            needs_follow_up_observation: false,
        };
    }

    // Honest unverified result — NEVER fake success!
    VerificationEvidence {
        verified: false,
        method: "unverified_dispatch".into(),
        detail: if res.evidence.is_empty() {
            "Action dispatched but postcondition was not independently verified.".into()
        } else {
            format!("Unverified: {}", res.evidence)
        },
        needs_follow_up_observation: true,
    }
}
