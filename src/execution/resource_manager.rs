//! Resource conflict manager for safe concurrent execution across workers.
//!
//! Allows genuinely independent workers (e.g., `Filesystem` inspection + `Browser` CDP
//! navigation + `Inspection` queries) to run in parallel while strictly serializing
//! conflicting operations against the same foreground window, pointer, keyboard, or path.

use crate::execution::task::{StepNode, WorkerKind};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceKey {
    /// Physical mouse, keyboard, focus, or window-state manipulation.
    ForegroundInput,
    /// Shared CDP browser target / active tab mutations.
    BrowserCdp,
    /// Mutating filesystem operations targeting a normalized path prefix.
    FilesystemWrite(String),
    /// Lifecycle changes for a specific application name.
    AppLifecycle(String),
}

/// Computes the exclusive resource locks required to safely execute `node`.
/// Read-only inspection steps return an empty set so they can run freely in parallel!
pub fn required_resources(node: &StepNode) -> HashSet<ResourceKey> {
    let mut keys = HashSet::new();
    let t = node.tool_name.as_str();

    // Pure read-only tools never conflict with each other or with unrelated workers.
    if matches!(
        t,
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
            | "verify_screen_change"
            | "capture_screen"
    ) {
        return keys;
    }

    match node.worker {
        WorkerKind::Browser => {
            // CDP operates independently of the physical foreground window!
            keys.insert(ResourceKey::BrowserCdp);
        }
        WorkerKind::Filesystem => {
            if t == "open_folder" || t == "open_file" {
                keys.insert(ResourceKey::ForegroundInput);
            } else {
                let raw_path = node
                    .args
                    .get("path")
                    .or_else(|| node.args.get("destination"))
                    .or_else(|| node.args.get("dst"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("global")
                    .to_lowercase();
                keys.insert(ResourceKey::FilesystemWrite(raw_path));
            }
        }
        WorkerKind::AppProcess => {
            let app = node
                .args
                .get("app")
                .or_else(|| node.args.get("name"))
                .or_else(|| node.args.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .trim()
                .to_lowercase();
            keys.insert(ResourceKey::AppLifecycle(app));
            if matches!(t, "application_open" | "application_activate" | "open_application" | "switch_application") {
                keys.insert(ResourceKey::ForegroundInput);
            }
        }
        WorkerKind::Windows => {
            keys.insert(ResourceKey::ForegroundInput);
        }
        WorkerKind::Inspection => {}
    }

    keys
}

pub fn conflicts(held: &HashSet<ResourceKey>, needed: &HashSet<ResourceKey>) -> bool {
    if needed.is_empty() || held.is_empty() {
        return false;
    }
    needed.iter().any(|k| held.contains(k))
}
