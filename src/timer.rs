//! Real monotonic-clock Windows Timer Engine for SkyDesk.
//!
//! - Uses `std::time::Instant` for drift-free active countdowns.
//! - Persists active/paused timers to `%LOCALAPPDATA%\SkyDesk\timers.json` with UTC epoch
//!   deadlines so running timers survive restarts.
//! - Deduplicates accidental double-starts within a 5 s window.
//! - Emits real Windows expiration notifications (`MessageBeep` + non-blocking toast + UI event).
//! - Supports natural duration parsing ("five minutes", "30 seconds", "1 hour 15 min", "2m 30s").

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerState {
    Running,
    Paused,
    Expired,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerRecord {
    pub id: u64,
    pub label: String,
    pub total_secs: u64,
    pub remaining_secs: u64,
    pub state: TimerState,
    pub deadline_epoch_ms: Option<u128>,
    pub created_epoch_ms: u128,
}

struct LiveTimer {
    rec: TimerRecord,
    deadline: Option<Instant>,
    paused_remaining: Duration,
}

struct TimerManager {
    next_id: u64,
    timers: Vec<LiveTimer>,
    loaded: bool,
    watcher_started: bool,
    last_notifications: Vec<String>,
}

static MGR: OnceLock<Mutex<TimerManager>> = OnceLock::new();

fn mgr() -> &'static Mutex<TimerManager> {
    MGR.get_or_init(|| {
        Mutex::new(TimerManager {
            next_id: 1,
            timers: Vec::new(),
            loaded: false,
            watcher_started: false,
            last_notifications: Vec::new(),
        })
    })
}

fn now_epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn store_path() -> PathBuf {
    crate::settings::data_dir().join("timers.json")
}

fn save_locked(m: &TimerManager) {
    let snap: Vec<TimerRecord> = m
        .timers
        .iter()
        .map(|t| {
            let mut r = t.rec.clone();
            r.remaining_secs = effective_remaining(t).as_secs();
            r
        })
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&snap) {
        let p = store_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, json);
    }
}

fn ensure_loaded_locked(m: &mut TimerManager) {
    if m.loaded {
        return;
    }
    m.loaded = true;
    let p = store_path();
    let Ok(raw) = std::fs::read_to_string(p) else { return };
    let Ok(items) = serde_json::from_str::<Vec<TimerRecord>>(&raw) else { return };
    let now_ms = now_epoch_ms();
    let now_inst = Instant::now();
    for rec in items {
        m.next_id = m.next_id.max(rec.id + 1);
        match rec.state {
            TimerState::Running => {
                if let Some(dl_ms) = rec.deadline_epoch_ms {
                    if dl_ms > now_ms {
                        let rem = Duration::from_millis((dl_ms - now_ms) as u64);
                        m.timers.push(LiveTimer {
                            rec,
                            deadline: Some(now_inst + rem),
                            paused_remaining: rem,
                        });
                    }
                }
            }
            TimerState::Paused => {
                let rem = Duration::from_secs(rec.remaining_secs);
                m.timers.push(LiveTimer {
                    rec,
                    deadline: None,
                    paused_remaining: rem,
                });
            }
            _ => {}
        }
    }
}

fn effective_remaining(t: &LiveTimer) -> Duration {
    match t.rec.state {
        TimerState::Running => t
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or_default(),
        TimerState::Paused => t.paused_remaining,
        _ => Duration::ZERO,
    }
}

fn notify_expiration(label: &str, total_secs: u64) {
    let msg = format!("Timer finished: {label} ({}).", format_duration(total_secs));
    crate::diagnostics::record(0, "timer_expired", true, &msg);
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBeep(kind: u32) -> i32;
        }
        unsafe {
            let _ = MessageBeep(0x0000_0040); // MB_ICONASTERISK
        }
        // Fire non-blocking Windows toast notification (best-effort; never blocks countdown thread).
        let safe_msg = msg.replace('\'', "");
        let script = format!(
            "$ErrorActionPreference='SilentlyContinue'; \
             [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime] | Out-Null; \
             $t=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
             $x=$t.GetElementsByTagName('text'); $x.Item(0).AppendChild($t.CreateTextNode('SkyDesk Timer'))|Out-Null; \
             $x.Item(1).AppendChild($t.CreateTextNode('{safe_msg}'))|Out-Null; \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('SkyDesk').Show([Windows.UI.Notifications.ToastNotification]::new($t))"
        );
        let mut cmd = std::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let _ = cmd.spawn();
    }
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    g.last_notifications.push(msg);
    if g.last_notifications.len() > 16 {
        g.last_notifications.remove(0);
    }
}

fn ensure_watcher_locked(m: &mut TimerManager) {
    if m.watcher_started {
        return;
    }
    m.watcher_started = true;
    thread::Builder::new()
        .name("skydesk-timer".into())
        .spawn(|| loop {
            thread::sleep(Duration::from_millis(200));
            let mut expired: Vec<(String, u64)> = Vec::new();
            {
                let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                let mut changed = false;
                for t in &mut g.timers {
                    if t.rec.state == TimerState::Running {
                        if let Some(dl) = t.deadline {
                            if now >= dl {
                                t.rec.state = TimerState::Expired;
                                t.rec.remaining_secs = 0;
                                t.deadline = None;
                                expired.push((t.rec.label.clone(), t.rec.total_secs));
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    save_locked(&g);
                }
            }
            for (label, secs) in expired {
                notify_expiration(&label, secs);
            }
        })
        .ok();
}

pub fn drain_notifications() -> Vec<String> {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut g.last_notifications)
}

pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 && m > 0 {
        format!("{h}h {m}m {s}s")
    } else if h > 0 {
        format!("{h}h {s}s")
    } else if m > 0 && s > 0 {
        format!("{m}m {s}s")
    } else if m > 0 {
        format!("{m} min")
    } else {
        format!("{s} sec")
    }
}

fn word_to_num(w: &str) -> Option<u64> {
    match w {
        "a" | "an" | "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        "nine" => Some(9),
        "ten" => Some(10),
        "fifteen" => Some(15),
        "twenty" => Some(20),
        "thirty" => Some(30),
        "forty" => Some(40),
        "forty-five" | "fortyfive" => Some(45),
        "fifty" => Some(50),
        "sixty" => Some(60),
        "half" => None,
        _ => w.parse::<u64>().ok(),
    }
}

/// Parses natural-language timer durations (e.g. `"five minutes"`, `"10s"`, `"1 hour 15 min"`,
/// `"ten-minute countdown"`, `"2m 30s"`). Returns `None` if no valid duration is stated.
pub fn parse_duration_secs(text: &str) -> Option<u64> {
    let clean = text
        .to_lowercase()
        .replace('-', " ")
        .replace(',', " ")
        .replace(['.', '!', '?'], " ");
    let tokens: Vec<&str> = clean.split_whitespace().collect();
    let mut total: u64 = 0;
    let mut matched = false;
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        // Compact form like "5m", "30s", "1h"
        if tok.len() >= 2 && tok.as_bytes()[0].is_ascii_digit() {
            let split_idx = tok.find(|c: char| !c.is_ascii_digit()).unwrap_or(tok.len());
            if split_idx < tok.len() {
                if let Ok(n) = tok[..split_idx].parse::<u64>() {
                    let unit = &tok[split_idx..];
                    let mult = match unit {
                        "s" | "sec" | "secs" | "second" | "seconds" => Some(1),
                        "m" | "min" | "mins" | "minute" | "minutes" => Some(60),
                        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600),
                        _ => None,
                    };
                    if let Some(m) = mult {
                        total = total.saturating_add(n.saturating_mul(m));
                        matched = true;
                        i += 1;
                        continue;
                    }
                }
            }
        }
        if tok == "half" && tokens.get(i + 1) == Some(&"an") && tokens.get(i + 2) == Some(&"hour") {
            total = total.saturating_add(1800);
            matched = true;
            i += 3;
            continue;
        }
        if let Some(n) = word_to_num(tok) {
            if let Some(&unit) = tokens.get(i + 1) {
                let mult = match unit {
                    "s" | "sec" | "secs" | "second" | "seconds" => Some(1),
                    "m" | "min" | "mins" | "minute" | "minutes" => Some(60),
                    "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600),
                    _ => None,
                };
                if let Some(m) = mult {
                    total = total.saturating_add(n.saturating_mul(m));
                    matched = true;
                    i += 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    if matched && total > 0 && total <= 86_400 * 7 {
        Some(total)
    } else {
        None
    }
}

pub fn start_timer(duration_secs: u64, label: Option<&str>) -> Result<TimerRecord, String> {
    if duration_secs == 0 || duration_secs > 86_400 * 7 {
        return Err("Timer duration must be between 1 second and 7 days.".to_string());
    }
    let lbl = label.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Timer").to_string();
    let now_ms = now_epoch_ms();
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut g);
    ensure_watcher_locked(&mut g);

    // Deduplicate accidental duplicate starts within 5 s for same duration + label.
    if let Some(dup) = g.timers.iter().find(|t| {
        t.rec.state == TimerState::Running
            && t.rec.total_secs == duration_secs
            && t.rec.label.eq_ignore_ascii_case(&lbl)
            && now_ms.saturating_sub(t.rec.created_epoch_ms) < 5000
    }) {
        return Ok(dup.rec.clone());
    }

    let id = g.next_id;
    g.next_id += 1;
    let dl_ms = now_ms + (duration_secs as u128 * 1000);
    let rec = TimerRecord {
        id,
        label: lbl,
        total_secs: duration_secs,
        remaining_secs: duration_secs,
        state: TimerState::Running,
        deadline_epoch_ms: Some(dl_ms),
        created_epoch_ms: now_ms,
    };
    g.timers.push(LiveTimer {
        rec: rec.clone(),
        deadline: Some(Instant::now() + Duration::from_secs(duration_secs)),
        paused_remaining: Duration::from_secs(duration_secs),
    });
    save_locked(&g);
    crate::diagnostics::record(0, "timer_started", true, format!("id={id} label='{}' secs={duration_secs}", rec.label));
    Ok(rec)
}

pub fn pause_timer(id: Option<u64>) -> Result<TimerRecord, String> {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut g);
    let t = g
        .timers
        .iter_mut()
        .rev()
        .find(|x| x.rec.state == TimerState::Running && id.is_none_or(|want| x.rec.id == want))
        .ok_or_else(|| "No running timer found to pause.".to_string())?;
    let rem = effective_remaining(t);
    t.paused_remaining = rem;
    t.deadline = None;
    t.rec.remaining_secs = rem.as_secs();
    t.rec.deadline_epoch_ms = None;
    t.rec.state = TimerState::Paused;
    let out = t.rec.clone();
    save_locked(&g);
    Ok(out)
}

pub fn resume_timer(id: Option<u64>) -> Result<TimerRecord, String> {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut g);
    ensure_watcher_locked(&mut g);
    let t = g
        .timers
        .iter_mut()
        .rev()
        .find(|x| x.rec.state == TimerState::Paused && id.is_none_or(|want| x.rec.id == want))
        .ok_or_else(|| "No paused timer found to resume.".to_string())?;
    let rem = t.paused_remaining;
    if rem.is_zero() {
        return Err("Timer has already finished.".to_string());
    }
    t.deadline = Some(Instant::now() + rem);
    t.rec.deadline_epoch_ms = Some(now_epoch_ms() + rem.as_millis());
    t.rec.remaining_secs = rem.as_secs();
    t.rec.state = TimerState::Running;
    let out = t.rec.clone();
    save_locked(&g);
    Ok(out)
}

pub fn cancel_timer(id: Option<u64>) -> Result<TimerRecord, String> {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut g);
    let t = g
        .timers
        .iter_mut()
        .rev()
        .find(|x| matches!(x.rec.state, TimerState::Running | TimerState::Paused) && id.is_none_or(|want| x.rec.id == want))
        .ok_or_else(|| "No active timer found to cancel.".to_string())?;
    t.deadline = None;
    t.paused_remaining = Duration::ZERO;
    t.rec.remaining_secs = 0;
    t.rec.deadline_epoch_ms = None;
    t.rec.state = TimerState::Cancelled;
    let out = t.rec.clone();
    save_locked(&g);
    Ok(out)
}

pub fn list_timers() -> Vec<TimerRecord> {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut g);
    g.timers
        .iter()
        .filter(|t| matches!(t.rec.state, TimerState::Running | TimerState::Paused))
        .map(|t| {
            let mut r = t.rec.clone();
            r.remaining_secs = effective_remaining(t).as_secs();
            r
        })
        .collect()
}

pub fn status_summary() -> String {
    let active = list_timers();
    if active.is_empty() {
        "No active timers.".to_string()
    } else {
        active
            .iter()
            .map(|t| {
                let st = if t.state == TimerState::Paused { "paused" } else { "running" };
                format!("#{} {} — {} remaining ({st})", t.id, t.label, format_duration(t.remaining_secs))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_natural_durations_and_handles_lifecycle() {
        assert_eq!(parse_duration_secs("start a timer for five minutes"), Some(300));
        assert_eq!(parse_duration_secs("set a timer for 30 seconds"), Some(30));
        assert_eq!(parse_duration_secs("start a ten-minute countdown"), Some(600));
        assert_eq!(parse_duration_secs("set a timer for one hour"), Some(3600));
        assert_eq!(parse_duration_secs("timer 1h 15m 20s"), Some(4520));
        assert_eq!(parse_duration_secs("start a timer"), None);

        let r = start_timer(60, Some("unit_test_timer")).unwrap();
        assert_eq!(r.state, TimerState::Running);
        let dup = start_timer(60, Some("unit_test_timer")).unwrap();
        assert_eq!(dup.id, r.id); // deduplicated!
        let p = pause_timer(Some(r.id)).unwrap();
        assert_eq!(p.state, TimerState::Paused);
        let res = resume_timer(Some(r.id)).unwrap();
        assert_eq!(res.state, TimerState::Running);
        let c = cancel_timer(Some(r.id)).unwrap();
        assert_eq!(c.state, TimerState::Cancelled);
    }
}
