//! Lightweight Chrome DevTools Protocol (CDP) browser automation wrapper.
//! Uses `scripts/cdp_bridge.py` (Python stdlib + installed `websockets` — no Playwright download).
//!
//! Fallback hierarchy: CDP -> UIA -> Win32 -> Tier 2 Vision.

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

static NEXT_CDP_ID: AtomicU64 = AtomicU64::new(1);
static CDP_WORKER: OnceLock<Mutex<CdpWorker>> = OnceLock::new();

struct CdpWorker {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<String>>,
}

impl CdpWorker {
    fn empty() -> Self {
        Self { child: None, stdin: None, rx: None }
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.as_mut().and_then(|c| c.try_wait().ok()), Some(None))
    }

    fn spawn(&mut self) -> Result<(), String> {
        self.kill();
        let script = script_path().ok_or_else(|| "scripts/cdp_bridge.py not found.".to_string())?;
        let mut cmd = Command::new("python");
        cmd.arg("-u")
            .arg(script)
            .arg("--serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| format!("Could not start persistent CDP worker: {e}"))?;
        let stdin = child.stdin.take().ok_or_else(|| "CDP worker missing stdin.".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "CDP worker missing stdout.".to_string())?;
        let (tx, rx) = mpsc::channel::<String>();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let t = line.trim().to_string();
                if !t.is_empty() && tx.send(t).is_err() {
                    break;
                }
            }
        });
        self.child = Some(child);
        self.stdin = Some(stdin);
        self.rx = Some(rx);
        Ok(())
    }

    fn kill(&mut self) {
        self.stdin = None;
        self.rx = None;
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn graceful_shutdown(&mut self) {
        if let Some(mut sin) = self.stdin.take() {
            let id = NEXT_CDP_ID.fetch_add(1, Ordering::Relaxed);
            let _ = writeln!(sin, "{}", json!({"id": id, "cmd": "quit"}));
            let _ = sin.flush();
        }
        self.kill();
    }

    fn send(&mut self, mut payload: Value, timeout: Duration) -> Result<Value, String> {
        if !self.is_alive() {
            self.spawn()?;
        }
        let req_id = NEXT_CDP_ID.fetch_add(1, Ordering::Relaxed);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("id".into(), json!(req_id));
        }
        let line = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        if let Some(rx) = self.rx.as_ref() {
            while rx.try_recv().is_ok() {}
        }
        if let Some(sin) = self.stdin.as_mut() {
            writeln!(sin, "{line}").and_then(|_| sin.flush()).map_err(|e| {
                self.kill();
                format!("CDP worker write failed: {e}")
            })?;
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let Some(rx) = self.rx.as_ref() else { break };
            match rx.recv_timeout(rem) {
                Ok(raw) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        if v.get("id").and_then(|x| x.as_u64()) == Some(req_id) || v.get("id").is_none() {
                            return Ok(v);
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.kill();
                    return Err(format!("CDP request timed out after {} ms.", timeout.as_millis()));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.kill();
                    return Err("CDP worker exited unexpectedly.".to_string());
                }
            }
        }
        Err("CDP worker returned no response.".to_string())
    }
}

pub fn shutdown() {
    if let Some(m) = CDP_WORKER.get() {
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        g.graceful_shutdown();
    }
}

fn script_path() -> Option<PathBuf> {
    let candidates = [
        std::env::current_dir().ok().map(|d| d.join("scripts").join("cdp_bridge.py")),
        std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("scripts").join("cdp_bridge.py"))),
        std::env::current_exe().ok().and_then(|e| {
            e.parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .map(|d| d.join("scripts").join("cdp_bridge.py"))
        }),
        Some(crate::settings::data_dir().join("cdp_bridge.py")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub fn call(payload: Value) -> Result<Value, String> {
    let cmd_name = payload.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
    let read_only = matches!(cmd_name, "detect" | "inspect" | "inspect_form" | "extract_content" | "find_element" | "chess_read_board" | "list_accounts");
    let max_tries = if read_only { 2 } else { 1 };
    let mut last_err = String::new();
    for attempt in 0..max_tries {
        let res = {
            let mut g = CDP_WORKER.get_or_init(|| Mutex::new(CdpWorker::empty())).lock().unwrap_or_else(|e| e.into_inner());
            g.send(payload.clone(), Duration::from_secs(12))
        };
        match res {
            Ok(v) => return Ok(v),
            Err(e) => last_err = e,
        }
        if attempt + 1 < max_tries {
            thread::sleep(Duration::from_millis(80));
        }
    }
    Err(last_err)
}

pub fn detect() -> Result<Value, String> {
    call(json!({"cmd": "detect"}))
}

pub fn navigate(url: &str) -> Result<Value, String> {
    call(json!({"cmd": "navigate", "url": url}))
}

pub fn inspect() -> Result<Value, String> {
    call(json!({"cmd": "inspect"}))
}

pub fn click(selector: Option<&str>, text: Option<&str>) -> Result<Value, String> {
    call(json!({
        "cmd": "click",
        "selector": selector.unwrap_or(""),
        "text": text.unwrap_or(""),
    }))
}

pub fn fill(selector: &str, value: &str) -> Result<Value, String> {
    call(json!({"cmd": "fill", "selector": selector, "value": value}))
}

pub fn inspect_form() -> Result<Value, String> {
    call(json!({"cmd": "inspect_form"}))
}

pub fn fill_form(fields: Value) -> Result<Value, String> {
    call(json!({"cmd": "fill_form", "fields": fields}))
}

pub fn open_tab(url: &str) -> Result<Value, String> {
    call(json!({"cmd": "open_tab", "url": url}))
}

pub fn adjust_numeric(selector: &str, delta: Option<f64>, target_value: Option<f64>) -> Result<Value, String> {
    let mut payload = json!({"cmd": "adjust_numeric", "selector": selector});
    if let Some(d) = delta {
        payload["delta"] = json!(d);
    }
    if let Some(t) = target_value {
        payload["target_value"] = json!(t);
    }
    call(payload)
}

pub fn scroll_page(direction: &str, amount: i32) -> Result<Value, String> {
    call(json!({"cmd": "scroll_page", "direction": direction, "amount": amount}))
}

pub fn drag_drop(source_selector: &str, dest_selector: &str) -> Result<Value, String> {
    call(json!({"cmd": "drag_drop", "source_selector": source_selector, "dest_selector": dest_selector}))
}

pub fn upload_file(file_path: &str, selector: Option<&str>) -> Result<Value, String> {
    call(json!({
        "cmd": "upload_file",
        "file_path": file_path,
        "selector": selector.unwrap_or("input[type=\"file\"]"),
    }))
}

pub fn scroll_to_element(selector: Option<&str>, text: Option<&str>) -> Result<Value, String> {
    call(json!({
        "cmd": "scroll_to_element",
        "selector": selector.unwrap_or(""),
        "text": text.unwrap_or(""),
    }))
}

pub fn element_state(selector: &str) -> Result<Value, String> {
    call(json!({"cmd": "element_state", "selector": selector}))
}

pub fn close_tab(tab_id: Option<&str>, url_contains: Option<&str>) -> Result<Value, String> {
    call(json!({
        "cmd": "close_tab",
        "tab_id": tab_id.unwrap_or(""),
        "url_contains": url_contains.unwrap_or(""),
    }))
}

pub fn find_element(query: &str) -> Result<Value, String> {
    call(json!({"cmd": "find_element", "query": query}))
}

pub fn extract_content() -> Result<Value, String> {
    call(json!({"cmd": "extract_content"}))
}

pub fn select_option(selector: &str, value: &str) -> Result<Value, String> {
    call(json!({"cmd": "select_option", "selector": selector, "value": value}))
}

pub fn toggle_checkbox(selector: &str, checked: Option<bool>) -> Result<Value, String> {
    let mut payload = json!({"cmd": "toggle_checkbox", "selector": selector});
    if let Some(c) = checked {
        payload["checked"] = json!(c);
    }
    call(payload)
}

pub fn chess_read_board() -> Result<Value, String> {
    call(json!({"cmd": "chess_read_board"}))
}

pub fn chess_make_move(from_sq: &str, to_sq: &str, promotion: Option<&str>) -> Result<Value, String> {
    let mut payload = json!({"cmd": "chess_make_move", "from": from_sq, "to": to_sq});
    if let Some(p) = promotion {
        payload["promotion"] = json!(p);
    }
    call(payload)
}

pub fn list_accounts() -> Result<Value, String> {
    call(json!({"cmd": "list_accounts"}))
}

pub fn select_account(query: &str) -> Result<Value, String> {
    call(json!({"cmd": "select_account", "query": query}))
}
