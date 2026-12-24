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
const MAX_JSONL_BYTES: u64 = 1_048_576; // 1 MB rolling cap
static NEXT_TURN_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CORR_ID: AtomicU64 = AtomicU64::new(1000);

pub fn new_correlation_id() -> u64 {
    NEXT_CORR_ID.fetch_add(1, Ordering::Relaxed)
}

fn append_jsonl_disk(ev: &DiagEvent) {
    let path = crate::settings::data_dir().join("diagnostics.jsonl");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() >= MAX_JSONL_BYTES {
            let _ = std::fs::rename(&path, path.with_extension("jsonl.prev"));
        }
    }
    let line = serde_json::json!({
        "ts": ev.timestamp_secs,
        "cid": ev.turn_id,
        "stage": ev.stage,
        "ok": ev.ok,
        "detail": ev.detail,
    });
    if let Ok(s) = serde_json::to_string(&line) {
        use std::io::Write;
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| writeln!(f, "{s}"));
    }
}

pub fn last_error_summary() -> Option<String> {
    let guard = events().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .rev()
        .find(|e| !e.ok)
        .map(|e| format!("[cid={} {}] {}", e.turn_id, e.stage, e.detail))
}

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
    let ev = DiagEvent {
        turn_id,
        timestamp_secs: ts,
        stage: stage.to_string(),
        detail: safe,
        ok,
    };
    append_jsonl_disk(&ev);
    guard.push_back(ev);
}

pub fn recent(limit: usize) -> Vec<DiagEvent> {
    let guard = events().lock().unwrap_or_else(|e| e.into_inner());
    let start = guard.len().saturating_sub(limit);
    guard.iter().skip(start).cloned().collect()
}

pub fn format_recent(limit: usize) -> String {
    let perf = format_perf_summary();
    let items = recent(limit);
    if items.is_empty() {
        return format!("{perf}\n(no diagnostic events yet)");
    }
    let body = items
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
        .join("\n");
    format!("{perf}\n────────────────────────────────────────────\n{body}")
}

#[derive(Debug, Clone)]
pub struct TaskPerf {
    pub turn_id: u64,
    pub category: String,
    pub total_ms: u64,
    pub intent_ms: u64,
    pub app_resolve_ms: u64,
    pub first_model_ms: u64,
    pub first_tool_ms: u64,
    pub first_action_ms: u64,
    pub first_verified_ms: u64,
    pub model_calls: u32,
    pub recoveries: u32,
    pub est_tokens: usize,
    pub mem_mb: f64,
}

static PERF: OnceLock<Mutex<VecDeque<TaskPerf>>> = OnceLock::new();

fn perf_log() -> &'static Mutex<VecDeque<TaskPerf>> {
    PERF.get_or_init(|| Mutex::new(VecDeque::with_capacity(128)))
}

pub fn record_task_perf(turn_id: u64, total_ms: u64, model_calls: u32, est_tokens: usize, mem_mb: f64) {
    record_task_perf_full(TaskPerf {
        turn_id,
        category: "general".into(),
        total_ms,
        intent_ms: 0,
        app_resolve_ms: 0,
        first_model_ms: 0,
        first_tool_ms: 0,
        first_action_ms: 0,
        first_verified_ms: 0,
        model_calls,
        recoveries: 0,
        est_tokens,
        mem_mb,
    });
}

pub fn record_task_perf_full(entry: TaskPerf) {
    let mut g = perf_log().lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= 128 {
        g.pop_front();
    }
    g.push_back(entry);
}

fn percentile_sorted(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn perf_stats() -> (usize, u64, u64, f64, f64) {
    let g = perf_log().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_empty() {
        return (0, 0, 0, 0.0, 0.0);
    }
    let mut durs: Vec<u64> = g.iter().map(|p| p.total_ms).collect();
    durs.sort_unstable();
    let median = percentile_sorted(&durs, 0.50);
    let p95 = percentile_sorted(&durs, 0.95);
    let avg_calls = g.iter().map(|p| p.model_calls as f64).sum::<f64>() / g.len() as f64;
    let last_mem = g.back().map(|p| p.mem_mb).unwrap_or(0.0);
    (g.len(), median, p95, avg_calls, last_mem)
}

pub fn perf_stats_percentiles() -> (usize, u64, u64, u64, u64, u32) {
    let g = perf_log().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_empty() {
        return (0, 0, 0, 0, 0, 0);
    }
    let mut durs: Vec<u64> = g.iter().map(|p| p.total_ms).collect();
    durs.sort_unstable();
    let mut first_acts: Vec<u64> = g.iter().filter(|p| p.first_action_ms > 0).map(|p| p.first_action_ms).collect();
    first_acts.sort_unstable();
    let recs: u32 = g.iter().map(|p| p.recoveries).sum();
    (
        g.len(),
        percentile_sorted(&durs, 0.50),
        percentile_sorted(&durs, 0.95),
        percentile_sorted(&durs, 0.99),
        percentile_sorted(&first_acts, 0.50),
        recs,
    )
}

pub fn format_perf_summary() -> String {
    let (n, med, p95, avg_calls, mem) = perf_stats();
    if n == 0 {
        return format!("PERF: no completed tasks yet · mem={:.1} MB", crate::win::process_memory_mb());
    }
    let (_, _, _, p99, first_act_p50, recoveries) = perf_stats_percentiles();
    format!(
        "PERF ({n} task{}): p50={med}ms · p95={p95}ms · p99={p99}ms · first_action_p50={first_act_p50}ms · avg_model_calls={avg_calls:.1} · recoveries={recoveries} · mem={mem:.1} MB",
        if n == 1 { "" } else { "s" }
    )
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

        record_task_perf(tid, 120, 1, 400, 32.0);
        record_task_perf(tid + 1, 200, 2, 420, 32.5);
        let (n, med, p95, _avg, _mem) = perf_stats();
        assert!(n >= 2 && p95 >= med);
    }
}
