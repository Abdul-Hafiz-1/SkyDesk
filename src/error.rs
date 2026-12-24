//! Typed failure taxonomy, panic containment boundaries, and crash-log persistence.
//!
//! Ordinary task/tool/worker/model/observation failures MUST stay inside their
//! task boundary and NEVER terminate the SkyDesk process, Gemini Live session,
//! or egui UI event loop.

#![allow(dead_code)]

use crate::diagnostics;
use crate::settings::data_dir;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    TaskExecutionError,
    ToolExecutionError,
    WorkerProcessError,
    ModelConnectionError,
    ModelResponseError,
    DesktopObservationError,
    ApplicationFatalError,
}

impl FailureClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TaskExecutionError => "TaskExecutionError",
            Self::ToolExecutionError => "ToolExecutionError",
            Self::WorkerProcessError => "WorkerProcessError",
            Self::ModelConnectionError => "ModelConnectionError",
            Self::ModelResponseError => "ModelResponseError",
            Self::DesktopObservationError => "DesktopObservationError",
            Self::ApplicationFatalError => "ApplicationFatalError",
        }
    }

    pub fn is_recoverable(self) -> bool {
        !matches!(self, Self::ApplicationFatalError)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkyDeskError {
    pub class: FailureClass,
    pub correlation_id: u64,
    pub component: String,
    pub message: String,
    pub recoverable: bool,
    pub retry_hint: String,
}

impl SkyDeskError {
    pub fn new(
        class: FailureClass,
        correlation_id: u64,
        component: impl Into<String>,
        message: impl Into<String>,
        retry_hint: impl Into<String>,
    ) -> Self {
        let safe_msg = crate::security::redact_secrets(&message.into());
        Self {
            class,
            correlation_id,
            component: component.into(),
            message: safe_msg,
            recoverable: class.is_recoverable(),
            retry_hint: retry_hint.into(),
        }
    }

    pub fn display_short(&self) -> String {
        format!("[{} #{}] {}: {}", self.class.as_str(), self.correlation_id, self.component, self.message)
    }
}

static PANIC_COUNT: AtomicU64 = AtomicU64::new(0);
static HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

pub fn panic_count() -> u64 {
    PANIC_COUNT.load(Ordering::Relaxed)
}

pub fn crash_log_path() -> std::path::PathBuf {
    data_dir().join("crash.log")
}

/// Installs a process-wide panic hook that writes redacted crash diagnostics to
/// `%LOCALAPPDATA%\SkyDesk\crash.log` and `diagnostics.jsonl` before delegating.
pub fn install_panic_hook() {
    HOOK_INSTALLED.get_or_init(|| {
        let prev = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let n = PANIC_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            let thread = std::thread::current();
            let tname = thread.name().unwrap_or("unnamed");
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".into());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic payload".into()
            };
            let safe = crate::security::redact_secrets(&payload);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let line = format!("[{ts}] PANIC #{n} thread={tname} loc={loc} msg={safe}\n");
            let _ = OpenOptions::new()
                .create(true)
                .append(true)
                .open(crash_log_path())
                .and_then(|mut f| f.write_all(line.as_bytes()));
            diagnostics::record(0, "panic_contained", false, line.trim());
            prev(info);
        }));
    });
}

/// Reads the last `max_lines` entries of the persisted crash log (if any).
pub fn read_recent_crashes(max_lines: usize) -> Vec<String> {
    let Ok(text) = fs::read_to_string(crash_log_path()) else {
        return Vec::new();
    };
    let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].to_vec()
}

/// Executes `f` inside a `catch_unwind` containment boundary so a worker/tool panic
/// converts cleanly into a typed `SkyDeskError` instead of crashing SkyDesk.
pub fn run_contained<T, F>(
    component: &str,
    correlation_id: u64,
    class: FailureClass,
    f: F,
) -> Result<T, SkyDeskError>
where
    F: FnOnce() -> Result<T, String>,
{
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(msg)) => {
            let err = SkyDeskError::new(
                class,
                correlation_id,
                component,
                msg,
                "Inspect error details and retry with an alternative strategy.",
            );
            diagnostics::record(correlation_id, "contained_error", false, err.display_short());
            Err(err)
        }
        Err(payload) => {
            let raw = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unexpected panic".into()
            };
            let err = SkyDeskError::new(
                FailureClass::WorkerProcessError,
                correlation_id,
                component,
                format!("Contained panic: {raw}"),
                "Worker panic isolated; task failed cleanly without terminating SkyDesk.",
            );
            diagnostics::record(correlation_id, "contained_panic", false, err.display_short());
            Err(err)
        }
    }
}

/// Classifies a raw error string into the appropriate non-fatal `FailureClass`.
pub fn classify_error(component: &str, msg: &str) -> FailureClass {
    let comp = component.to_lowercase();
    let low = msg.to_lowercase();
    if comp.contains("live") || comp.contains("gemini") || comp.contains("model") {
        if low.contains("connect") || low.contains("websocket") || low.contains("timeout") || low.contains("429") || low.contains("quota") || low.contains("401") || low.contains("403") {
            return FailureClass::ModelConnectionError;
        }
        return FailureClass::ModelResponseError;
    }
    if comp.contains("screen") || comp.contains("obs") || comp.contains("desktop") {
        return FailureClass::DesktopObservationError;
    }
    if comp.contains("worker") || comp.contains("uia") || comp.contains("cdp") || comp.contains("python") || low.contains("broken pipe") || low.contains("exited") {
        return FailureClass::WorkerProcessError;
    }
    if comp.contains("task") || comp.contains("orchestrator") {
        return FailureClass::TaskExecutionError;
    }
    FailureClass::ToolExecutionError
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_worker_panic_without_crashing_process() {
        let before = panic_count();
        let res: Result<(), SkyDeskError> = run_contained(
            "test_worker",
            42,
            FailureClass::ToolExecutionError,
            || -> Result<(), String> {
                panic!("simulated worker crash");
            },
        );
        let err = res.expect_err("panic must be converted into typed error");
        assert_eq!(err.class, FailureClass::WorkerProcessError);
        assert_eq!(err.correlation_id, 42);
        assert!(err.recoverable);
        assert!(err.message.contains("simulated worker crash"));
        let _ = before;
    }

    #[test]
    fn classifies_failure_domains_accurately() {
        assert_eq!(classify_error("gemini_live", "429 quota exceeded"), FailureClass::ModelConnectionError);
        assert_eq!(classify_error("gemini_live", "malformed JSON response"), FailureClass::ModelResponseError);
        assert_eq!(classify_error("screen_capture", "BitBlt failed"), FailureClass::DesktopObservationError);
        assert_eq!(classify_error("uia_worker", "broken pipe"), FailureClass::WorkerProcessError);
        assert_eq!(classify_error("click", "target not found"), FailureClass::ToolExecutionError);
        assert!(FailureClass::ToolExecutionError.is_recoverable());
        assert!(!FailureClass::ApplicationFatalError.is_recoverable());
    }
}
