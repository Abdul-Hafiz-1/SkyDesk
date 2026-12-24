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
}
