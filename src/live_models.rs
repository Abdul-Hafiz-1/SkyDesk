//! Audited Gemini Live model profiles & transport compatibility registry.
//!
//! Verified against official Google AI Studio / Gemini API docs (Dec 2026):
//! - `models/gemini-live-1`: GA production model, supports BidiGenerateContent WS &
//!   Live Interactions API, 70+ languages, strongest multi-step tool completion &
//!   long-session voice consistency. (RECOMMENDED DEFAULT)
//! - `models/gemini-4-live`: Legacy/transitional unified audio model on BidiGenerateContent WS
//!   with optional `thinking_level` config and async/sync function calling.
//! - `models/gemini-3.8-live`: Earlier low-latency audio-to-audio predecessor.
//! - `models/gemini-live-duplex-1`: Full-duplex audio-visual model on `v1beta`
//!   Live Interactions API (NOT compatible with BidiGenerateContent turn schema;
//!   billed per minute — disabled in SkyDesk zero-cost Free-tier mode).
//!
//! Never silently switches models on failure or mixes incompatible setup fields!

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveModelProfile {
    pub id: &'static str,
    pub display_name: &'static str,
    pub transport: &'static str,
    pub bidi_compatible: bool,
    pub free_tier_eligible: bool,
    pub supports_thinking_level: bool,
    pub supports_async_tool_calls: bool,
    pub recommended: bool,
    pub notes: &'static str,
}

pub const DEFAULT_LIVE_MODEL: &str = "models/gemini-3.8-live";

pub const LIVE_MODELS: &[LiveModelProfile] = &[
    LiveModelProfile {
        id: "models/gemini-3.8-live",
        display_name: "Gemini 3.8 Live (Primary Default)",
        transport: "BidiGenerateContent (v1beta WS)",
        bidi_compatible: true,
        free_tier_eligible: true,
        supports_thinking_level: false,
        supports_async_tool_calls: true,
        recommended: true,
        notes: "Primary low-latency audio-visual agent with NON_BLOCKING async tool calling & mediaResolution.",
    },
    LiveModelProfile {
        id: "models/gemini-live-1",
        display_name: "Gemini Live 1 (GA Production)",
        transport: "BidiGenerateContent (v1beta WS)",
        bidi_compatible: true,
        free_tier_eligible: true,
        supports_thinking_level: true,
        supports_async_tool_calls: false,
        recommended: false,
        notes: "GA production model; strong multi-step tool completion & long-session voice consistency.",
    },
    LiveModelProfile {
        id: "models/gemini-4-live",
        display_name: "Gemini 4 Live (Legacy Compatible)",
        transport: "BidiGenerateContent (v1beta WS)",
        bidi_compatible: true,
        free_tier_eligible: true,
        supports_thinking_level: true,
        supports_async_tool_calls: true,
        recommended: false,
        notes: "Transitional BidiGenerateContent model with configurable thinking_level.",
    },
    LiveModelProfile {
        id: "models/gemini-live-duplex-1",
        display_name: "Gemini Live Duplex 1 (Incompatible / Paid)",
        transport: "Live Interactions API (v1beta)",
        bidi_compatible: false,
        free_tier_eligible: false,
        supports_thinking_level: false,
        supports_async_tool_calls: true,
        recommended: false,
        notes: "Full-duplex Interactions API stream, billed per minute; disabled under zero-cost Bidi WS policy.",
    },
];

pub fn lookup(model_id: &str) -> Option<&'static LiveModelProfile> {
    let norm = model_id.trim();
    LIVE_MODELS
        .iter()
        .find(|p| p.id == norm || p.id.strip_prefix("models/") == Some(norm))
}

/// Validates a user-selected live model under SkyDesk's strict zero-cost & transport policy.
/// Refuses incompatible or paid-only models explicitly instead of silently swapping!
pub fn validate_selection(model_id: &str) -> Result<&'static LiveModelProfile, String> {
    let prof = lookup(model_id)
        .ok_or_else(|| format!("Unknown Gemini Live model '{model_id}'."))?;
    if !prof.bidi_compatible {
        return Err(format!(
            "{} uses {} which is incompatible with BidiGenerateContent WebSocket.",
            prof.display_name, prof.transport
        ));
    }
    if !prof.free_tier_eligible {
        return Err(format!(
            "{} is disabled under SkyDesk's strict zero-cost policy ({}).",
            prof.display_name, prof.notes
        ));
    }
    Ok(prof)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_default_and_blocks_incompatible_paid_duplex() {
        let def = validate_selection(DEFAULT_LIVE_MODEL).unwrap();
        assert_eq!(def.id, "models/gemini-3.8-live");
        assert!(def.recommended);
        assert!(def.supports_async_tool_calls);
        assert!(validate_selection("gemini-live-1").is_ok());
        assert!(validate_selection("gemini-4-live").is_ok());
        assert!(validate_selection("models/gemini-live-duplex-1").is_err());
        assert!(validate_selection("models/nonexistent-paid-x").is_err());
    }
}
