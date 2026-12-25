//! Reusable structured-application adapter interface.
//!
//! Enables domain-specific semantic control (chess boards, spreadsheets, structured forms)
//! without reinventing orchestration or dropping to fragile visual clicks.

#![allow(dead_code)]

use serde_json::Value;

pub mod chess;
pub mod timer;

pub trait AppAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn detect(&self) -> bool;
    fn observe(&self) -> Result<Value, String>;
    fn parse_state(&self, raw: &Value) -> Result<Value, String>;
    fn validate_action(&self, state: &Value, action: &Value) -> Result<(), String>;
    fn execute_action(&self, action: &Value) -> Result<Value, String>;
    fn verify_result(&self, before: &Value, action: &Value, after: &Value) -> Result<bool, String>;
    fn recover(&self, err: &str) -> String;
}

/// Runs the full adapter lifecycle: observe -> parse -> validate -> execute -> observe -> verify.
pub fn execute_via_adapter(adapter: &dyn AppAdapter, action: &Value) -> Result<Value, String> {
    let raw_before = adapter.observe()?;
    let state_before = adapter.parse_state(&raw_before)?;
    adapter.validate_action(&state_before, action)?;
    let _exec = adapter.execute_action(action)?;
    let raw_after = adapter.observe()?;
    let state_after = adapter.parse_state(&raw_after)?;
    let verified = adapter.verify_result(&state_before, action, &state_after)?;
    if verified {
        Ok(serde_json::json!({
            "ok": true,
            "verified": true,
            "adapter": adapter.name(),
            "before": state_before,
            "after": state_after,
        }))
    } else {
        Err(format!(
            "Adapter '{}' action verification failed. Recovery: {}",
            adapter.name(),
            adapter.recover("verification mismatch")
        ))
    }
}
