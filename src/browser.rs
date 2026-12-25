//! Lightweight Chrome DevTools Protocol (CDP) browser automation wrapper.
//! Uses `scripts/cdp_bridge.py` (Python stdlib + installed `websockets` — no Playwright download).
//!
//! Fallback hierarchy: CDP -> UIA -> Win32 -> Tier 2 Vision.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;

fn script_path() -> Option<PathBuf> {
    let candidates = [
        std::env::current_dir().ok().map(|d| d.join("scripts").join("cdp_bridge.py")),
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
    let script = script_path().ok_or_else(|| "scripts/cdp_bridge.py not found.".to_string())?;
    let arg = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let mut last_err = String::new();
    // Bounded single retry on transient CDP socket drops (never retries mutating calls blindly).
    let cmd_name = payload.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
    let max_tries = if matches!(cmd_name, "detect" | "inspect" | "inspect_form" | "extract_content" | "find_element" | "chess_read_board") {
        2
    } else {
        1
    };
    for attempt in 0..max_tries {
        let mut cmd = Command::new("python");
        cmd.arg("-u").arg(&script).arg(&arg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        match cmd.output() {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if stdout.is_empty() {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    last_err = if err.is_empty() { "CDP bridge returned empty output.".to_string() } else { err };
                } else {
                    return serde_json::from_str::<Value>(&stdout)
                        .map_err(|e| format!("Bad CDP bridge JSON: {e}"));
                }
            }
            Err(e) => last_err = format!("Could not invoke CDP bridge: {e}"),
        }
        if attempt + 1 < max_tries {
            std::thread::sleep(std::time::Duration::from_millis(120));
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
