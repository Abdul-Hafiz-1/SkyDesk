//! Physical human-input yield monitor (`PhysicalInputMonitorWindows` parity).
//! Tracks quiet periods recovered from `FUN_1400f9760`:
//! - `pointerQuietPeriodMilliseconds`
//! - `keyboardQuietPeriodMilliseconds`
//! - `clickQuietPeriodMilliseconds`
//! Uses lightweight polling and skips SkyDesk's own injected events.

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static LAST_PHYSICAL_MS: AtomicU64 = AtomicU64::new(0);
static LAST_SELF_INJECT_MS: AtomicU64 = AtomicU64::new(0);
static HUMAN_YIELD_ENABLED: AtomicBool = AtomicBool::new(true);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn set_enabled(enabled: bool) {
    HUMAN_YIELD_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn mark_self_input() {
    LAST_SELF_INJECT_MS.store(now_ms(), Ordering::Relaxed);
}

pub fn note_physical_input() {
    let t = now_ms();
    let last_self = LAST_SELF_INJECT_MS.load(Ordering::Relaxed);
    if t.saturating_sub(last_self) > 120 {
        LAST_PHYSICAL_MS.store(t, Ordering::Relaxed);
    }
}

/// Returns true if automation should pause/yield because the human touched
/// mouse or keyboard within `quiet_ms`.
pub fn should_yield(quiet_ms: u64) -> bool {
    if !HUMAN_YIELD_ENABLED.load(Ordering::Relaxed) || quiet_ms == 0 {
        return false;
    }
    let last = LAST_PHYSICAL_MS.load(Ordering::Relaxed);
    last != 0 && now_ms().saturating_sub(last) < quiet_ms
}

/// Helper to pause briefly while polling the kill latch until quiet period elapses.
pub fn wait_if_yielding(quiet_ms: u64, cancel: Option<&AtomicBool>) -> bool {
    let deadline = Instant::now() + Duration::from_millis(quiet_ms.min(2000));
    while should_yield(quiet_ms) {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) || crate::security::is_killed() {
            return false;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yield_respects_enabled_and_self_inject_guard() {
        set_enabled(true);
        mark_self_input();
        LAST_PHYSICAL_MS.store(0, Ordering::Relaxed);
        note_physical_input(); // ignored because self input was just marked
        assert!(!should_yield(500));

        LAST_SELF_INJECT_MS.store(0, Ordering::Relaxed);
        note_physical_input();
        assert!(should_yield(500));

        set_enabled(false);
        assert!(!should_yield(500));
        set_enabled(true);
    }
}
