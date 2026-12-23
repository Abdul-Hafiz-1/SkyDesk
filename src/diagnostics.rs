//! Structured, privacy-safe diagnostics and turn-timeline observability.
//! Every agent turn receives a unique ID and records key lifecycle stages
//! (input -> context -> provider -> tool -> permission -> verify -> response -> TTS).
//! All messages are passed through `security::redact_secrets` before storage.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_EVENTS: usize = 300;
static NEXT_TURN_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct DiagEvent {
    pub turn_id: u64,
    pub timestamp_secs: u64,
    pub stage: String,
    pub detail: String,
    pub ok: bool,
}

static EVENTS: OnceLock<Mutex<VecDeque<DiagEvent>>> = OnceLock::new();

fn events() -> &'static Mutex<VecDeque<DiagEvent>> {
    EVENTS.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_EVENTS)))
}

pub fn new_turn_id() -> u64 {
    NEXT_TURN_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn record(turn_id: u64, stage: &str, ok: bool, detail: impl AsRef<str>) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let safe = crate::security::redact_secrets(detail.as_ref());
    let mut guard = events().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= MAX_EVENTS {
        guard.pop_front();
    }
    guard.push_back(DiagEvent {
        turn_id,
        timestamp_secs: ts,
        stage: stage.to_string(),
        detail: safe,
        ok,
    });
}

pub fn recent(limit: usize) -> Vec<DiagEvent> {
    let guard = events().lock().unwrap_or_else(|e| e.into_inner());
    let start = guard.len().saturating_sub(limit);
    guard.iter().skip(start).cloned().collect()
}

pub fn format_recent(limit: usize) -> String {
    let items = recent(limit);
    if items.is_empty() {
        return "(no diagnostic events yet)".to_string();
    }
    items
        .into_iter()
        .map(|e| {
            let sod = e.timestamp_secs % 86_400;
            let mark = if e.ok { "OK" } else { "ERR" };
            format!(
                "{:02}:{:02}:{:02} [T{:03}] {} {} — {}",
                sod / 3600,
                (sod % 3600) / 60,
                sod % 60,
                e.turn_id,
                mark,
                e.stage,
                e.detail
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_turn_timeline_and_redacts_secrets() {
        let tid = new_turn_id();
        record(tid, "provider_error", false, "failed with gsk_secret_token_98765");
        let items = recent(5);
        let found = items.iter().rev().find(|e| e.turn_id == tid).unwrap();
        assert!(!found.ok);
        assert!(!found.detail.contains("secret_token"));
        assert!(found.detail.contains("gsk_[REDACTED]"));
    }
}
