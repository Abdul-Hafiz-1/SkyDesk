//! One-time, expiring approval tokens for consequential desktop actions.
//!
//! Guarantees:
//! - Every approval references a unique `id` (`apr-<N>`).
//! - Expires after `TTL_SECS` (60 s).
//! - Consumed strictly once (reusing an approved ID fails).
//! - Never lets an LLM self-authorize a risky action.

#![allow(dead_code)]

use crate::agent::tools::ToolCall;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const APPROVAL_TTL: Duration = Duration::from_secs(60);
static NEXT_APPROVAL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct PendingApproval {
    pub id: String,
    pub call: ToolCall,
    pub reason: String,
    pub source: String, // "live" | "typed"
    pub created_at: Instant,
    pub expires_at: Instant,
}

impl PendingApproval {
    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    pub fn remaining_secs(&self) -> u64 {
        self.expires_at
            .saturating_duration_since(Instant::now())
            .as_secs()
    }
}

#[derive(Debug, Default)]
pub struct ApprovalQueue {
    current: Option<PendingApproval>,
}

impl ApprovalQueue {
    pub fn create(&mut self, call: ToolCall, reason: String, source: &str) -> PendingApproval {
        let n = NEXT_APPROVAL_ID.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        let entry = PendingApproval {
            id: format!("apr-{n}"),
            call,
            reason,
            source: source.to_string(),
            created_at: now,
            expires_at: now + APPROVAL_TTL,
        };
        self.current = Some(entry.clone());
        entry
    }

    pub fn active(&mut self) -> Option<&PendingApproval> {
        if self.current.as_ref().is_some_and(|p| p.is_expired()) {
            self.current = None;
        }
        self.current.as_ref()
    }

    /// Consumes the pending approval strictly once if ID matches and it has not expired.
    pub fn consume_approve(&mut self, id: &str) -> Option<PendingApproval> {
        let matches_valid = self
            .current
            .as_ref()
            .is_some_and(|p| p.id == id && !p.is_expired());
        if matches_valid {
            self.current.take()
        } else {
            if self.current.as_ref().is_some_and(|p| p.is_expired()) {
                self.current = None;
            }
            None
        }
    }

    pub fn consume_active_approve(&mut self) -> Option<PendingApproval> {
        let valid = self.current.as_ref().is_some_and(|p| !p.is_expired());
        if valid {
            self.current.take()
        } else {
            self.current = None;
            None
        }
    }

    pub fn deny(&mut self, id: &str) -> bool {
        if self.current.as_ref().is_some_and(|p| p.id == id) {
            self.current = None;
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.current = None;
    }
}

pub fn is_explicit_approval(text: &str) -> bool {
    let low = text.trim().trim_end_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    matches!(
        low.as_str(),
        "yes" | "yes please" | "approve" | "approved" | "confirm" | "proceed" | "go ahead" | "do it"
    )
}

pub fn is_explicit_denial(text: &str) -> bool {
    let low = text.trim().trim_end_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    matches!(
        low.as_str(),
        "no" | "no thanks" | "deny" | "cancel" | "stop" | "don't" | "do not" | "never mind"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_call() -> ToolCall {
        ToolCall {
            id: "c1".into(),
            name: "browser_click".into(),
            arguments: json!({"text": "Submit Registration"}),
        }
    }

    #[test]
    fn approval_token_is_single_use_and_id_checked() {
        let mut q = ApprovalQueue::default();
        let p = q.create(sample_call(), "Submit form".into(), "live");
        assert!(q.consume_approve("apr-wrong").is_none());
        assert!(q.active().is_some());

        let got = q.consume_approve(&p.id);
        assert!(got.is_some());
        // Second consumption MUST fail (strictly one-time!).
        assert!(q.consume_approve(&p.id).is_none());
        assert!(q.active().is_none());
    }

    #[test]
    fn expired_approval_is_rejected() {
        let mut q = ApprovalQueue::default();
        let mut p = q.create(sample_call(), "Pay".into(), "typed");
        p.expires_at = Instant::now() - Duration::from_secs(1);
        q.current = Some(p.clone());
        assert!(q.consume_approve(&p.id).is_none());
        assert!(q.active().is_none());
    }

    #[test]
    fn deny_clears_only_matching_token() {
        let mut q = ApprovalQueue::default();
        let p = q.create(sample_call(), "Send".into(), "live");
        assert!(!q.deny("other"));
        assert!(q.deny(&p.id));
        assert!(q.active().is_none());
        assert!(is_explicit_approval("Yes please."));
        assert!(is_explicit_denial("cancel!"));
        assert!(!is_explicit_approval("maybe later"));
    }
}
