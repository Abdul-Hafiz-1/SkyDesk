//! Persistent Tier 1 Windows UI Automation worker manager (`scripts/uia_bridge.py`).
//!
//! - Reuses a single Python process across sequential requests (eliminates ~1.1 s cold imports).
//! - Serializes access so concurrent threads never interleave JSON-Lines frames.
//! - Correlates every call with a monotonic request `id`.
//! - Enforces hard per-request timeouts via a dedicated stdout reader thread.
//! - Captures stderr purely for diagnostics (never pollutes stdout protocol).
//! - Automatically restarts on crash, EOF, or timeout.
//! - Shuts down cleanly on `shutdown()` (called in `SkyDeskApp::on_exit`).

#![allow(dead_code)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_RESTARTS: u32 = 3;

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);
static WORKER: OnceLock<Mutex<UiaWorker>> = OnceLock::new();

fn script_path() -> Option<PathBuf> {
    let candidates = [
        std::env::current_dir().ok().map(|d| d.join("scripts").join("uia_bridge.py")),
        std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("scripts").join("uia_bridge.py"))),
        std::env::current_exe().ok().and_then(|e| {
            e.parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .map(|d| d.join("scripts").join("uia_bridge.py"))
        }),
        Some(crate::settings::data_dir().join("uia_bridge.py")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

struct UiaWorker {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<String>>,
    restarts: u32,
}

impl UiaWorker {
    fn empty() -> Self {
        Self { child: None, stdin: None, rx: None, restarts: 0 }
    }

    fn is_alive(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    fn spawn(&mut self) -> Result<(), String> {
        self.kill();
        let script = script_path().ok_or_else(|| "scripts/uia_bridge.py not found.".to_string())?;
        let mut cmd = Command::new("python");
        cmd.arg("-u")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("Could not start persistent UIA worker: {e}"))?;
        let stdin = child.stdin.take().ok_or_else(|| "UIA worker missing stdin pipe.".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "UIA worker missing stdout pipe.".to_string())?;
        let stderr = child.stderr.take();

        let (tx, rx) = mpsc::channel::<String>();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() && tx.send(trimmed).is_err() {
                    break;
                }
            }
        });

        if let Some(err_stream) = stderr {
            thread::spawn(move || {
                let reader = BufReader::new(err_stream);
                for line in reader.lines().map_while(Result::ok) {
                    let t = line.trim();
                    if !t.is_empty() {
                        crate::diagnostics::record(0, "uia_worker", true, t);
                    }
                }
            });
        }

        let pid = child.id();
        crate::diagnostics::record(0, "uia_spawn", true, format!("pid={pid}"));
        self.child = Some(child);
        self.stdin = Some(stdin);
        self.rx = Some(rx);
        Ok(())
    }

    fn kill(&mut self) {
        self.stdin = None;
        self.rx = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn graceful_shutdown(&mut self) {
        if let Some(mut sin) = self.stdin.take() {
            let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
            let _ = writeln!(sin, "{}", json!({"id": id, "cmd": "quit"}));
            let _ = sin.flush();
        }
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_millis(800);
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    self.rx = None;
                    return;
                }
                thread::sleep(Duration::from_millis(30));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.rx = None;
    }

    fn send_and_wait(&mut self, mut payload: Value, timeout: Duration) -> Result<Value, String> {
        let mut last_err = String::new();
        for attempt in 0..=1 {
            if !self.is_alive() {
                if attempt > 0 && self.restarts >= MAX_RESTARTS {
                    return Err(format!("UIA worker exceeded restart limit: {last_err}"));
                }
                self.spawn()?;
                if attempt > 0 {
                    self.restarts += 1;
                }
            }

            let req_id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("id".to_string(), json!(req_id));
            }
            let line = serde_json::to_string(&payload)
                .map_err(|e| format!("Failed to serialize UIA request: {e}"))?;

            // Drain any stale unmatched lines before sending.
            if let Some(rx) = self.rx.as_ref() {
                while rx.try_recv().is_ok() {}
            }

            let write_ok = if let Some(sin) = self.stdin.as_mut() {
                writeln!(sin, "{line}").and_then(|_| sin.flush())
            } else {
                Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdin closed"))
            };
            if let Err(e) = write_ok {
                last_err = format!("UIA worker write failed: {e}");
                self.kill();
                continue;
            }

            let deadline = Instant::now() + timeout;
            let mut matched = None;
            while Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let recv = match self.rx.as_ref() {
                    Some(rx) => rx.recv_timeout(remaining),
                    None => break,
                };
                match recv {
                    Ok(raw) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                            let got_id = v.get("id").and_then(|x| x.as_u64());
                            if got_id == Some(req_id) || got_id.is_none() {
                                matched = Some(v);
                                break;
                            }
                        } else {
                            crate::diagnostics::record(0, "uia_bad_frame", false, &raw);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        last_err = format!("UIA request timed out after {} ms.", timeout.as_millis());
                        crate::diagnostics::record(0, "uia_timeout", false, &last_err);
                        self.kill();
                        return Err(last_err);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        last_err = "UIA worker exited unexpectedly.".to_string();
                        crate::diagnostics::record(0, "uia_crash", false, &last_err);
                        self.kill();
                        break;
                    }
                }
            }
            if let Some(v) = matched {
                self.restarts = 0;
                return Ok(v);
            }
        }
        Err(if last_err.is_empty() {
            "UIA worker failed to respond.".to_string()
        } else {
            last_err
        })
    }
}

impl Drop for UiaWorker {
    fn drop(&mut self) {
        self.graceful_shutdown();
    }
}

fn worker() -> &'static Mutex<UiaWorker> {
    WORKER.get_or_init(|| Mutex::new(UiaWorker::empty()))
}

pub fn request(payload: Value) -> Result<Value, String> {
    request_with_timeout(payload, DEFAULT_TIMEOUT)
}

pub fn request_with_timeout(payload: Value, timeout: Duration) -> Result<Value, String> {
    let mut guard = worker().lock().unwrap_or_else(|e| e.into_inner());
    guard.send_and_wait(payload, timeout)
}

pub fn ping() -> Result<Value, String> {
    request_with_timeout(json!({"cmd": "ping"}), Duration::from_secs(5))
}

pub fn snapshot(max_elements: usize) -> Result<String, String> {
    let v = request(json!({"cmd": "snapshot", "max_elements": max_elements}))?;
    serde_json::to_string(&v).map_err(|e| e.to_string())
}

pub fn invoke(handle: i64, target_id: i64) -> Result<String, String> {
    let v = request(json!({"cmd": "invoke", "handle": handle, "target_id": target_id}))?;
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        serde_json::to_string(&v).map_err(|e| e.to_string())
    } else {
        Err(v.get("error").and_then(|x| x.as_str()).unwrap_or("UIA invoke failed.").to_string())
    }
}

pub fn invoke_semantic(handle: i64, target_id: i64) -> Result<String, String> {
    let v = request(json!({"cmd": "invoke", "handle": handle, "target_id": target_id, "semantic_only": true}))?;
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        serde_json::to_string(&v).map_err(|e| e.to_string())
    } else {
        Err(v.get("error").and_then(|x| x.as_str()).unwrap_or("Control lacks semantic invoke pattern.").to_string())
    }
}

pub fn set_value(handle: i64, target_id: i64, value: &str) -> Result<Value, String> {
    request(json!({"cmd": "set_value", "handle": handle, "target_id": target_id, "value": value}))
}

pub fn fill_form(handle: i64, fields: Value) -> Result<Value, String> {
    request(json!({"cmd": "fill_form", "handle": handle, "fields": fields}))
}

pub fn toggle(handle: i64, target_id: i64) -> Result<Value, String> {
    toggle_state(handle, target_id, None)
}

pub fn toggle_state(handle: i64, target_id: i64, checked: Option<bool>) -> Result<Value, String> {
    let mut payload = json!({"cmd": "toggle", "handle": handle, "target_id": target_id});
    if let Some(c) = checked {
        payload["checked"] = json!(c);
    }
    request(payload)
}

pub fn inspect_dropdown(handle: i64, target_id: i64) -> Result<Value, String> {
    request(json!({"cmd": "inspect_dropdown", "handle": handle, "target_id": target_id}))
}

pub fn select_dropdown_option(handle: i64, target_id: i64, option: &str, index: i64) -> Result<Value, String> {
    request(json!({
        "cmd": "select_dropdown_option",
        "handle": handle,
        "target_id": target_id,
        "option": option,
        "index": index
    }))
}

pub fn select_item(handle: i64, target_id: i64) -> Result<Value, String> {
    request(json!({"cmd": "select", "handle": handle, "target_id": target_id}))
}

pub fn expand_collapse(handle: i64, target_id: i64, expand: bool) -> Result<Value, String> {
    request(json!({"cmd": "expand_collapse", "handle": handle, "target_id": target_id, "expand": expand}))
}

pub fn read_focused_value() -> Option<String> {
    let v = request_with_timeout(json!({"cmd": "read_focused_value"}), Duration::from_secs(3)).ok()?;
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        v.get("value").and_then(|x| x.as_str()).map(|s| s.to_string())
    } else {
        None
    }
}

pub fn read_focused_meta() -> Option<Value> {
    let v = request_with_timeout(json!({"cmd": "read_focused_value"}), Duration::from_secs(3)).ok()?;
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        Some(v)
    } else {
        None
    }
}

pub fn set_range_value(handle: i64, target_id: i64, value: f64) -> Result<Value, String> {
    request(json!({"cmd": "set_range_value", "handle": handle, "target_id": target_id, "value": value}))
}

pub fn fill_file_dialog(file_path: &str) -> Result<Value, String> {
    request_with_timeout(json!({"cmd": "fill_file_dialog", "file_path": file_path}), Duration::from_secs(10))
}

pub fn list_scroll_containers() -> Result<Value, String> {
    request(json!({"cmd": "list_scroll_containers"}))
}

pub fn scroll_container(target_id: i64, direction: &str, amount: i32) -> Result<Value, String> {
    request(json!({
        "cmd": "scroll_container",
        "target_id": target_id,
        "direction": direction,
        "amount": amount
    }))
}

pub fn find_and_reveal(query: &str, max_scrolls: i32) -> Result<Value, String> {
    request_with_timeout(
        json!({"cmd": "find_and_reveal", "query": query, "max_scrolls": max_scrolls}),
        Duration::from_secs(12),
    )
}

pub fn keyboard_activate(handle: i64, target_id: i64) -> Result<Value, String> {
    request(json!({"cmd": "keyboard_activate", "handle": handle, "target_id": target_id}))
}

pub fn inspect_hierarchy(max_nodes: usize) -> Result<Value, String> {
    request_with_timeout(json!({"cmd": "inspect_hierarchy", "max_nodes": max_nodes}), Duration::from_secs(10))
}

pub fn act_in_context(context: &str, target: &str, action: &str, max_scrolls: i32) -> Result<Value, String> {
    request_with_timeout(
        json!({
            "cmd": "act_in_context",
            "context": context,
            "target": target,
            "action": action,
            "max_scrolls": max_scrolls
        }),
        Duration::from_secs(15),
    )
}

pub fn shutdown() {
    if let Some(m) = WORKER.get() {
        let mut guard = m.lock().unwrap_or_else(|e| e.into_inner());
        guard.graceful_shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_persistent_worker_and_shuts_down_cleanly() {
        // Skip gracefully if Python/pywinauto script isn't present in test env.
        if script_path().is_none() {
            return;
        }
        let mut w = UiaWorker::empty();
        let p1 = w.send_and_wait(json!({"cmd": "ping"}), Duration::from_secs(6)).unwrap();
        let p2 = w.send_and_wait(json!({"cmd": "ping"}), Duration::from_secs(4)).unwrap();
        assert_eq!(p1.get("ok").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(p1.get("pid"), p2.get("pid"), "worker must reuse the same PID");
        assert!(p1.get("id") != p2.get("id"), "request IDs must be unique");

        // Unknown command should return structured error without crashing worker.
        let bad = w.send_and_wait(json!({"cmd": "does_not_exist"}), Duration::from_secs(4)).unwrap();
        assert_eq!(bad.get("ok").and_then(|x| x.as_bool()), Some(false));
        let p3 = w.send_and_wait(json!({"cmd": "ping"}), Duration::from_secs(4)).unwrap();
        assert_eq!(p1.get("pid"), p3.get("pid"), "worker must stay alive after bad command");

        w.graceful_shutdown();
        assert!(!w.is_alive());
    }
}
