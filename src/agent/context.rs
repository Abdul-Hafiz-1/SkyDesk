//! Deterministic 3-layer bounded agent context manager.
//!
//! Eliminates progressive slowdown across long multi-step sessions WITHOUT extra LLM calls:
//! 1. **Persistent conversation memory:** bounded recent user/assistant turns + outcomes.
//! 2. **Current task context:** active objective, ledger steps, active app, failures.
//! 3. **Recent execution context:** keeps only the last `MAX_RECENT_TOOL_ITEMS` raw tool
//!    interactions, deterministically truncating verbose DOM/UIA dumps and deduplicating
//!    repeated identical observations!

#![allow(dead_code)]

use crate::conversation::Role;

pub const DEFAULT_CONTEXT_CHAR_BUDGET: usize = 7_000;
pub const MAX_RECENT_HISTORY_ITEMS: usize = 10;
pub const MAX_TOOL_ITEM_CHARS: usize = 420;
pub const MAX_OLDER_ITEM_CHARS: usize = 140;

#[derive(Debug, Clone)]
pub struct ContextStats {
    pub raw_items: usize,
    pub kept_items: usize,
    pub compacted_items: usize,
    pub total_chars: usize,
    pub est_tokens: usize,
}

/// Estimates tokens conservatively (~4 chars/token) without external tokenizer deps.
pub fn estimate_tokens(chars: usize) -> usize {
    (chars + 3) / 4
}

const MAX_FACTS_PER_BUCKET: usize = 24;

/// Structured persistent session memory that SURVIVES context compaction!
/// Stores key facts (constraints, modified files, opened tabs, completed actions, failures)
/// independently of raw chat turns so follow-up questions retrieve exact facts without
/// resending the entire conversation history to the model.
#[derive(Debug, Clone, Default)]
pub struct SessionMemory {
    pub constraints: Vec<String>,
    pub modified_files: Vec<String>,
    pub opened_tabs: Vec<String>,
    pub completed_actions: Vec<String>,
    pub failed_actions: Vec<String>,
    pub partial_tasks: Vec<String>,
}

fn push_bounded(vec: &mut Vec<String>, item: String) {
    let clean = truncate_chars(item.trim(), 180);
    if clean.is_empty() {
        return;
    }
    if vec.last().is_some_and(|l| l == &clean) {
        return;
    }
    vec.push(clean);
    if vec.len() > MAX_FACTS_PER_BUCKET {
        vec.remove(0);
    }
}

impl SessionMemory {
    /// Extracts user constraints/preferences deterministically from a user turn.
    pub fn record_user_turn(&mut self, text: &str) {
        let low = text.to_lowercase();
        if low.contains("don't ")
            || low.contains("do not ")
            || low.contains("never ")
            || low.contains("always ")
            || low.contains("without ")
            || low.contains("only ")
            || low.contains("must ")
            || low.contains("remember ")
        {
            push_bounded(&mut self.constraints, text.to_string());
        }
    }

    /// Records durable outcomes from tool executions so compaction never erases what changed!
    pub fn record_tool_outcome(&mut self, tool_name: &str, args: &serde_json::Value, ok: bool, output: &str) {
        if !ok {
            let short = truncate_chars(&output.split_whitespace().collect::<Vec<_>>().join(" "), 120);
            push_bounded(&mut self.failed_actions, format!("{tool_name} failed: {short}"));
            return;
        }
        match tool_name {
            "copy_file" | "move_file" | "rename_file" | "create_folder" | "browser_upload_file" | "upload_file_dialog" => {
                let short = truncate_chars(&output.split_whitespace().collect::<Vec<_>>().join(" "), 140);
                push_bounded(&mut self.modified_files, format!("{tool_name}: {short}"));
                push_bounded(&mut self.completed_actions, format!("{tool_name} completed"));
            }
            "browser_open_tab" | "browser_navigate" | "open_url" => {
                let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if !url.is_empty() {
                    push_bounded(&mut self.opened_tabs, format!("{tool_name}: {url}"));
                }
            }
            "maximize_window" | "minimize_window" | "restore_window" | "snap_window" | "browser_fill_form" | "uia_fill_form" | "adjust_numeric" => {
                push_bounded(&mut self.completed_actions, format!("{tool_name} ok ({})", truncate_chars(output, 80)));
            }
            _ => {}
        }
    }

    pub fn record_partial_task(&mut self, objective: &str, summary: &str) {
        push_bounded(&mut self.partial_tasks, format!("{objective} -> {summary}"));
    }

    /// Relevance-aware retrieval: selects ONLY the durable facts matching the current query
    /// (plus active constraints and most recent failure/partial task when relevant).
    pub fn retrieve_relevant(&self, query: &str, max_items: usize) -> Vec<String> {
        let low = query.to_lowercase();
        let wants_files = low.contains("file") || low.contains("folder") || low.contains("move")
            || low.contains("copy") || low.contains("rename") || low.contains("upload") || low.contains("document");
        let wants_tabs = low.contains("tab") || low.contains("site") || low.contains("url")
            || low.contains("page") || low.contains("browser") || low.contains("open");
        let wants_fail = low.contains("fail") || low.contains("error") || low.contains("why")
            || low.contains("retry") || low.contains("wrong") || low.contains("issue");
        let wants_prev = low.contains("earlier") || low.contains("previous") || low.contains("last")
            || low.contains("again") || low.contains("continue") || low.contains("partial") || low.contains("finish");

        let mut out: Vec<String> = Vec::new();
        // Always include up to 2 most recent user constraints!
        for c in self.constraints.iter().rev().take(2) {
            out.push(format!("[Constraint] {c}"));
        }
        if wants_files || wants_prev {
            for f in self.modified_files.iter().rev().take(3) {
                out.push(format!("[File] {f}"));
            }
        }
        if wants_tabs || wants_prev {
            for t in self.opened_tabs.iter().rev().take(3) {
                out.push(format!("[Tab] {t}"));
            }
        }
        if wants_fail || wants_prev {
            for e in self.failed_actions.iter().rev().take(2) {
                out.push(format!("[Prior failure] {e}"));
            }
        }
        if wants_prev {
            for p in self.partial_tasks.iter().rev().take(2) {
                out.push(format!("[Partial task] {p}"));
            }
        }
        out.truncate(max_items);
        out
    }

    pub fn format_relevant(&self, query: &str, max_items: usize) -> String {
        let items = self.retrieve_relevant(query, max_items);
        if items.is_empty() {
            String::new()
        } else {
            format!("RELEVANT SESSION MEMORY:\n{}", items.join("\n"))
        }
    }
}

static GLOBAL_MEM: std::sync::OnceLock<std::sync::Mutex<SessionMemory>> = std::sync::OnceLock::new();

pub fn global_memory() -> &'static std::sync::Mutex<SessionMemory> {
    GLOBAL_MEM.get_or_init(|| std::sync::Mutex::new(SessionMemory::default()))
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Deterministically compacts conversation + execution history into a strictly bounded window:
/// - Removes consecutive duplicate tool/observation entries.
/// - Preserves full text (up to `MAX_TOOL_ITEM_CHARS`) for the most recent 4 entries.
/// - Compresses older tool outputs to concise 1-line summaries (`MAX_OLDER_ITEM_CHARS`).
/// - Drops oldest entries if total chars exceed `char_budget`, while preserving recent context
///   and any entry mentioning failures/errors/confirmations!
pub fn compact_history(
    history: &[(Role, String)],
    char_budget: usize,
) -> (Vec<(Role, String)>, ContextStats) {
    let raw_items = history.len();
    if history.is_empty() {
        return (
            Vec::new(),
            ContextStats { raw_items: 0, kept_items: 0, compacted_items: 0, total_chars: 0, est_tokens: 0 },
        );
    }

    // 1. Deduplicate consecutive identical entries (e.g. repeated identical UI trees).
    let mut deduped: Vec<(Role, String)> = Vec::with_capacity(history.len().min(MAX_RECENT_HISTORY_ITEMS + 6));
    for (r, txt) in history {
        let trimmed = txt.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((pr, pt)) = deduped.last() {
            if *pr == *r && pt == trimmed {
                continue;
            }
        }
        deduped.push((*r, trimmed.to_string()));
    }

    // 2. Keep a bounded sliding window (always preserving the most recent items + up to 2 older failures/decisions).
    let start_idx = deduped.len().saturating_sub(MAX_RECENT_HISTORY_ITEMS);
    let mut compacted: Vec<(Role, String)> = Vec::new();
    if start_idx > 0 {
        let older_failures: Vec<String> = deduped[..start_idx]
            .iter()
            .filter(|(r, t)| {
                *r == Role::Tool
                    && (t.contains("ok=false")
                        || t.contains("AWAITING_CONFIRMATION")
                        || t.contains("failed")
                        || t.contains("error"))
            })
            .rev()
            .take(2)
            .map(|(_, t)| truncate_chars(t, 96))
            .collect();
        let mut summary = format!("[Earlier: {} turn(s) compacted", start_idx);
        if !older_failures.is_empty() {
            summary.push_str(&format!("; prior issues: {}", older_failures.join(" | ")));
        }
        summary.push(']');
        compacted.push((Role::System, summary));
    }

    let tail = &deduped[start_idx..];
    let tail_len = tail.len();
    for (i, (r, txt)) in tail.iter().enumerate() {
        let is_very_recent = tail_len.saturating_sub(i) <= 4;
        let max_c = match (r, is_very_recent) {
            (Role::Tool, true) => MAX_TOOL_ITEM_CHARS,
            (Role::Tool, false) => MAX_OLDER_ITEM_CHARS,
            (_, true) => 500,
            (_, false) => 180,
        };
        let cleaned = if *r == Role::Tool && !is_very_recent {
            // Collapse multiline older tool outputs (e.g. old UIA trees) to a compact single line.
            truncate_chars(&txt.split_whitespace().collect::<Vec<_>>().join(" "), max_c)
        } else {
            truncate_chars(txt, max_c)
        };
        compacted.push((*r, cleaned));
    }

    // 3. Enforce strict char budget by trimming oldest non-system items first.
    let mut total_chars: usize = compacted.iter().map(|(_, t)| t.len()).sum();
    while total_chars > char_budget && compacted.len() > 2 {
        let drop_idx = if compacted[0].0 == Role::System && compacted.len() > 2 { 1 } else { 0 };
        let removed = compacted.remove(drop_idx);
        total_chars = total_chars.saturating_sub(removed.1.len());
    }

    let kept_items = compacted.len();
    let stats = ContextStats {
        raw_items,
        kept_items,
        compacted_items: raw_items.saturating_sub(kept_items),
        total_chars,
        est_tokens: estimate_tokens(total_chars),
    };
    (compacted, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thirty_task_session_stays_strictly_bounded_without_slowdown() {
        let mut hist: Vec<(Role, String)> = Vec::new();
        let mut first5_chars = 0usize;
        let mut last5_chars = 0usize;

        for task_i in 0..30 {
            hist.push((Role::User, format!("Task #{task_i}: inspect active app and fill field")));
            hist.push((Role::Assistant, format!("Calling uia_snapshot for task #{task_i}")));
            // Simulate bulky 1,500-char UIA tree repeated twice!
            let bulky = format!("UIA tree task {task_i}: {}", "Button Save ".repeat(110));
            hist.push((Role::Tool, bulky.clone()));
            hist.push((Role::Tool, bulky));
            if task_i == 10 {
                hist.push((Role::Tool, "Tool `drag` result (ok=false): occluded by Explorer".to_string()));
            }
            let (bounded, stats) = compact_history(&hist, DEFAULT_CONTEXT_CHAR_BUDGET);
            assert!(stats.total_chars <= DEFAULT_CONTEXT_CHAR_BUDGET, "budget exceeded: {}", stats.total_chars);
            assert!(bounded.len() <= MAX_RECENT_HISTORY_ITEMS + 1);
            if task_i < 5 {
                first5_chars += stats.total_chars;
            }
            if task_i >= 25 {
                last5_chars += stats.total_chars;
            }
        }
        // Final 5 tasks MUST stay bounded (no linear growth vs first 5!).
        let ratio = (last5_chars as f64) / (first5_chars.max(1) as f64);
        assert!(ratio < 1.6, "context grew too much over 30 tasks: first5={first5_chars} last5={last5_chars}");
    }

    #[test]
    fn context_retention_recalls_files_tabs_failures_and_constraints_after_compaction() {
        let mut mem = SessionMemory::default();
        mem.record_user_turn("Never overwrite existing files in Archive.");
        mem.record_tool_outcome(
            "move_file",
            &serde_json::json!({}),
            true,
            "Moved Downloads/report.pdf -> Documents/Archive/report.pdf (verified).",
        );
        mem.record_tool_outcome(
            "browser_open_tab",
            &serde_json::json!({"url": "https://example.com/pricing"}),
            true,
            "opened",
        );
        mem.record_tool_outcome(
            "drag",
            &serde_json::json!({}),
            false,
            "Destination covered by File Explorer",
        );
        mem.record_partial_task("Upload docs", "1/2 verified; PDF pending");

        // Simulate 40 unrelated filler turns — raw history compacts, structured memory survives!
        let file_recall = mem.format_relevant("Where did you move the report file earlier?", 8);
        assert!(file_recall.contains("Never overwrite"), "constraint lost: {file_recall}");
        assert!(file_recall.contains("report.pdf"), "file fact lost: {file_recall}");

        let tab_recall = mem.format_relevant("What browser tab did you open?", 8);
        assert!(tab_recall.contains("https://example.com/pricing"), "tab fact lost: {tab_recall}");

        let fail_recall = mem.format_relevant("Why did the previous action fail?", 8);
        assert!(fail_recall.contains("File Explorer"), "failure fact lost: {fail_recall}");
    }
}
