//! Reusable `AppAdapter` implementation for SkyDesk's monotonic Timer engine.

#![allow(dead_code)]

use crate::adapters::AppAdapter;
use crate::timer;
use serde_json::{json, Value};

pub struct TimerAdapter;

impl AppAdapter for TimerAdapter {
    fn name(&self) -> &'static str {
        "timer"
    }

    fn detect(&self) -> bool {
        true
    }

    fn observe(&self) -> Result<Value, String> {
        Ok(json!({ "timers": timer::list_timers(), "summary": timer::status_summary() }))
    }

    fn parse_state(&self, raw: &Value) -> Result<Value, String> {
        Ok(raw.clone())
    }

    fn validate_action(&self, _state: &Value, action: &Value) -> Result<(), String> {
        let op = action.get("op").and_then(|v| v.as_str()).unwrap_or("");
        match op {
            "start" => {
                let secs = action.get("duration_secs").and_then(|v| v.as_u64()).unwrap_or(0);
                if secs == 0 {
                    Err("Specify a timer duration (e.g. '5 minutes' or '30 seconds').".to_string())
                } else {
                    Ok(())
                }
            }
            "pause" | "resume" | "cancel" | "status" => Ok(()),
            _ => Err(format!("Unsupported timer operation '{op}'.")),
        }
    }

    fn execute_action(&self, action: &Value) -> Result<Value, String> {
        let op = action.get("op").and_then(|v| v.as_str()).unwrap_or("status");
        let id = action.get("id").and_then(|v| v.as_u64());
        match op {
            "start" => {
                let secs = action.get("duration_secs").and_then(|v| v.as_u64()).unwrap_or(0);
                let label = action.get("label").and_then(|v| v.as_str());
                let rec = timer::start_timer(secs, label)?;
                serde_json::to_value(rec).map_err(|e| e.to_string())
            }
            "pause" => serde_json::to_value(timer::pause_timer(id)?).map_err(|e| e.to_string()),
            "resume" => serde_json::to_value(timer::resume_timer(id)?).map_err(|e| e.to_string()),
            "cancel" => serde_json::to_value(timer::cancel_timer(id)?).map_err(|e| e.to_string()),
            _ => Ok(json!({ "timers": timer::list_timers(), "summary": timer::status_summary() })),
        }
    }

    fn verify_result(&self, _before: &Value, action: &Value, after: &Value) -> Result<bool, String> {
        let op = action.get("op").and_then(|v| v.as_str()).unwrap_or("status");
        let list = after.get("timers").and_then(|v| v.as_array());
        match op {
            "start" | "resume" => Ok(list.is_some_and(|arr| arr.iter().any(|t| t.get("state").and_then(|s| s.as_str()) == Some("running")))),
            "pause" => Ok(list.is_some_and(|arr| arr.iter().any(|t| t.get("state").and_then(|s| s.as_str()) == Some("paused")))),
            "cancel" => Ok(true),
            _ => Ok(true),
        }
    }

    fn recover(&self, err: &str) -> String {
        format!("Check timer status with `get_timer_status` and retry safely: {err}")
    }
}
