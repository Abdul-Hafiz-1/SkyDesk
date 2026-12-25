//! Authoritative `DesktopStateManager` synchronized via real Windows WinEvent hooks.
//!
//! Treats actual Windows OS state as the single source of truth — NEVER the model's
//! prior response or a stale screenshot!
//!
//! Monitors externally triggered changes with near-zero CPU overhead:
//! - `EVENT_SYSTEM_FOREGROUND` (`0x0003`) — user or app switched active window
//! - `EVENT_SYSTEM_DIALOGSTART` (`0x0010`) — modal/error dialog appeared
//! - `EVENT_SYSTEM_DIALOGEND` (`0x0011`) — dialog dismissed externally
//! - `EVENT_OBJECT_DESTROY` (`0x8001`) — top-level window closed externally
//!
//! Every real state transition bumps `state_revision`, updates the snapshot, and lets
//! `is_observation_valid()` reject stale coordinates / stale dialogs / closed HWNDs immediately.

#![allow(dead_code)]

use crate::diagnostics;
use crate::win;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, Serialize)]
pub struct DesktopStateSnapshot {
    pub state_revision: u64,
    pub geometry_revision: u64,
    pub foreground_hwnd: isize,
    pub foreground_title: String,
    pub foreground_exe: String,
    pub foreground_rect: [i32; 4],
    pub visible_window_count: usize,
    pub open_dialog_count: usize,
    pub menu_open: bool,
    pub last_event: String,
    pub last_change_ms: u128,
    pub last_user_interaction_ms: u128,
    pub sync_events_total: u64,
    pub stale_rejections: u64,
}

#[derive(Debug, Default)]
struct InnerState {
    foreground_hwnd: isize,
    foreground_title: String,
    foreground_exe: String,
    foreground_rect: [i32; 4],
    visible_window_count: usize,
    open_dialog_count: usize,
    menu_open: bool,
    last_event: String,
    last_change_ms: u128,
    last_user_interaction_ms: u128,
    sync_events_total: u64,
    stale_rejections: u64,
    hook_started: bool,
}

static STATE_REV: AtomicU64 = AtomicU64::new(1);
static GEOM_REV: AtomicU64 = AtomicU64::new(1);
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static MANAGER: OnceLock<Mutex<InnerState>> = OnceLock::new();

fn inner() -> &'static Mutex<InnerState> {
    MANAGER.get_or_init(|| Mutex::new(InnerState::default()))
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub fn current_revision() -> u64 {
    STATE_REV.load(Ordering::Relaxed)
}

pub fn current_geometry_revision() -> u64 {
    GEOM_REV.load(Ordering::Relaxed)
}

/// Records an authoritative desktop transition (from WinEvent hook, external user action,
/// or explicit sync poll). Returns the new `state_revision`.
pub fn notify_change(event_kind: &str, user_triggered: bool) -> u64 {
    let rev = STATE_REV.fetch_add(1, Ordering::Relaxed) + 1;
    let now = now_ms();
    #[cfg(windows)]
    let (fg_title, wins, dlgs) = (
        win::foreground_window_title(),
        win::list_windows_detailed(),
        win::inspect_dialogs(None, None),
    );
    #[cfg(not(windows))]
    let (fg_title, wins, dlgs): (String, Vec<String>, Vec<String>) = (String::new(), Vec::new(), Vec::new());

    {
        let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
        g.foreground_title = fg_title.clone();
        #[cfg(windows)]
        {
            if let Some(fg) = wins.iter().find(|w| w.is_foreground) {
                if g.foreground_rect != fg.rect {
                    let _ = GEOM_REV.fetch_add(1, Ordering::Relaxed);
                }
                g.foreground_hwnd = fg.hwnd;
                g.foreground_exe = fg.exe_stem.clone();
                g.foreground_rect = fg.rect;
            }
        }
        g.visible_window_count = wins.len();
        g.open_dialog_count = dlgs.len();
        g.last_event = event_kind.to_string();
        g.last_change_ms = now;
        if user_triggered {
            g.last_user_interaction_ms = now;
        }
        g.sync_events_total += 1;
    }
    diagnostics::record(
        0,
        "desktop_sync",
        true,
        format!("rev={rev} ev={event_kind} fg='{fg_title}' wins={} dlgs={}", wins.len(), dlgs.len()),
    );
    rev
}

/// Actively queries live Win32 state to synchronize snapshot right before critical actions.
pub fn sync_now(reason: &str) -> DesktopStateSnapshot {
    let _ = notify_change(reason, false);
    snapshot()
}

pub fn snapshot() -> DesktopStateSnapshot {
    let g = inner().lock().unwrap_or_else(|e| e.into_inner());
    DesktopStateSnapshot {
        state_revision: current_revision(),
        geometry_revision: current_geometry_revision(),
        foreground_hwnd: g.foreground_hwnd,
        foreground_title: g.foreground_title.clone(),
        foreground_exe: g.foreground_exe.clone(),
        foreground_rect: g.foreground_rect,
        visible_window_count: g.visible_window_count,
        open_dialog_count: g.open_dialog_count,
        menu_open: g.menu_open,
        last_event: g.last_event.clone(),
        last_change_ms: g.last_change_ms,
        last_user_interaction_ms: g.last_user_interaction_ms,
        sync_events_total: g.sync_events_total,
        stale_rejections: g.stale_rejections,
    }
}

/// Validates whether a coordinate/element observation captured at `(obs_revision, obs_geom_rev)`
/// targeting `expected_hwnd` with `expected_rect` is still valid against live desktop state.
pub fn is_window_observation_valid(
    obs_revision: u64,
    obs_geom_rev: u64,
    expected_hwnd: Option<isize>,
    expected_rect: Option<[i32; 4]>,
) -> Result<(), String> {
    is_observation_valid(obs_revision, expected_hwnd)?;
    let cur_geom = current_geometry_revision();
    if obs_geom_rev > 0 && cur_geom > obs_geom_rev {
        let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
        g.stale_rejections += 1;
        return Err(format!(
            "Stale geometry rejected (obs_geom={obs_geom_rev} < live_geom={cur_geom}). Window moved or resized; re-observe before clicking."
        ));
    }
    #[cfg(windows)]
    if let Some([el, et, er, eb]) = expected_rect {
        if let Some((_h, al, at, ar, ab)) = win::foreground_window_rect() {
            if (al - el).abs() > 4 || (at - et).abs() > 4 || (ar - er).abs() > 4 || (ab - eb).abs() > 4 {
                let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                g.stale_rejections += 1;
                return Err(format!(
                    "Window geometry shifted from [{el},{et},{er},{eb}] to [{al},{at},{ar},{ab}]. Re-observe before acting."
                ));
            }
        }
    }
    let _ = expected_rect;
    Ok(())
}

/// Validates whether an observation captured at `obs_revision` targeting `expected_hwnd`
/// is still valid against the authoritative live desktop!
pub fn is_observation_valid(obs_revision: u64, expected_hwnd: Option<isize>) -> Result<(), String> {
    let cur = current_revision();
    if obs_revision > 0 && cur > obs_revision {
        let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
        g.stale_rejections += 1;
        return Err(format!(
            "Stale observation rejected (obs_rev={obs_revision} < live_rev={cur}, last_event={}). Re-observe desktop before acting.",
            g.last_event
        ));
    }
    #[cfg(windows)]
    if let Some(h) = expected_hwnd.filter(|x| *x != 0) {
        if !win::list_open_windows().iter().any(|(wh, _)| *wh == h) {
            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
            g.stale_rejections += 1;
            return Err(format!("Target window handle {h} is no longer open (closed externally)."));
        }
    }
    let _ = expected_hwnd;
    Ok(())
}

/// Starts the low-overhead Win32 `SetWinEventHook` background monitor once per process.
pub fn start_event_monitor() {
    #[cfg(not(windows))]
    {
        return;
    }
    #[cfg(windows)]
    {
        {
            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
            if g.hook_started {
                return;
            }
            g.hook_started = true;
        }
        // Populate initial authoritative state synchronously.
        let _ = notify_change("init", false);

        thread::Builder::new()
            .name("skydesk-winevent".into())
            .spawn(|| {
                type Hwnd = *mut std::ffi::c_void;
                type Hhook = *mut std::ffi::c_void;
                #[repr(C)]
                struct MSG {
                    hwnd: Hwnd,
                    msg: u32,
                    wparam: usize,
                    lparam: isize,
                    time: u32,
                    pt_x: i32,
                    pt_y: i32,
                }
                #[link(name = "user32")]
                extern "system" {
                    fn SetWinEventHook(
                        event_min: u32,
                        event_max: u32,
                        hmod: *mut std::ffi::c_void,
                        cb: extern "system" fn(Hhook, u32, Hwnd, i32, i32, u32, u32),
                        id_process: u32,
                        id_thread: u32,
                        dw_flags: u32,
                    ) -> Hhook;
                    fn UnhookWinEvent(hook: Hhook) -> i32;
                    fn GetMessageW(msg: *mut MSG, hwnd: Hwnd, min: u32, max: u32) -> i32;
                }

                extern "system" fn on_win_event(
                    _hook: Hhook,
                    event: u32,
                    _hwnd: Hwnd,
                    id_object: i32,
                    id_child: i32,
                    _thread_id: u32,
                    _time: u32,
                ) {
                    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
                    const EVENT_SYSTEM_MENUPOPUPSTART: u32 = 0x0006;
                    const EVENT_SYSTEM_MENUPOPUPEND: u32 = 0x0007;
                    const EVENT_SYSTEM_DIALOGSTART: u32 = 0x0010;
                    const EVENT_SYSTEM_DIALOGEND: u32 = 0x0011;
                    const EVENT_OBJECT_DESTROY: u32 = 0x8001;
                    const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
                    const OBJID_WINDOW: i32 = 0;

                    match event {
                        EVENT_SYSTEM_FOREGROUND => {
                            let _ = STATE_REV.fetch_add(1, Ordering::Relaxed);
                            let _ = GEOM_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let title = win::foreground_window_title();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.foreground_title = title;
                            g.menu_open = false;
                            g.last_event = "foreground_changed".into();
                            g.last_change_ms = now;
                            g.last_user_interaction_ms = now;
                            g.sync_events_total += 1;
                        }
                        EVENT_SYSTEM_MENUPOPUPSTART => {
                            let _ = STATE_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.menu_open = true;
                            g.last_event = "menu_opened".into();
                            g.last_change_ms = now;
                            g.sync_events_total += 1;
                        }
                        EVENT_SYSTEM_MENUPOPUPEND => {
                            let _ = STATE_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.menu_open = false;
                            g.last_event = "menu_closed".into();
                            g.last_change_ms = now;
                            g.sync_events_total += 1;
                        }
                        EVENT_OBJECT_LOCATIONCHANGE if id_object == OBJID_WINDOW && id_child == 0 => {
                            let _ = GEOM_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.last_event = "window_moved".into();
                            g.last_change_ms = now;
                            g.sync_events_total += 1;
                        }
                        EVENT_SYSTEM_DIALOGSTART => {
                            let _ = STATE_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.last_event = "dialog_started".into();
                            g.last_change_ms = now;
                            g.sync_events_total += 1;
                        }
                        EVENT_SYSTEM_DIALOGEND => {
                            let _ = STATE_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.last_event = "dialog_ended".into();
                            g.last_change_ms = now;
                            g.last_user_interaction_ms = now;
                            g.sync_events_total += 1;
                        }
                        EVENT_OBJECT_DESTROY if id_object == OBJID_WINDOW && id_child == 0 => {
                            let _ = STATE_REV.fetch_add(1, Ordering::Relaxed);
                            let now = now_ms();
                            let mut g = inner().lock().unwrap_or_else(|e| e.into_inner());
                            g.last_event = "window_destroyed".into();
                            g.last_change_ms = now;
                            g.last_user_interaction_ms = now;
                            g.sync_events_total += 1;
                        }
                        _ => {}
                    }
                }

                const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
                const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                let h1 = unsafe { SetWinEventHook(0x0003, 0x0003, std::ptr::null_mut(), on_win_event, 0, 0, flags) };
                let h_menu = unsafe { SetWinEventHook(0x0006, 0x0007, std::ptr::null_mut(), on_win_event, 0, 0, flags) };
                let h2 = unsafe { SetWinEventHook(0x0010, 0x0011, std::ptr::null_mut(), on_win_event, 0, 0, flags) };
                let h3 = unsafe { SetWinEventHook(0x8001, 0x8001, std::ptr::null_mut(), on_win_event, 0, 0, flags) };
                let h4 = unsafe { SetWinEventHook(0x800B, 0x800B, std::ptr::null_mut(), on_win_event, 0, 0, flags) };
                HOOK_ACTIVE.store(!h1.is_null(), Ordering::Relaxed);

                let mut msg = unsafe { std::mem::zeroed::<MSG>() };
                while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {}

                unsafe {
                    if !h1.is_null() { UnhookWinEvent(h1); }
                    if !h_menu.is_null() { UnhookWinEvent(h_menu); }
                    if !h2.is_null() { UnhookWinEvent(h2); }
                    if !h3.is_null() { UnhookWinEvent(h3); }
                    if !h4.is_null() { UnhookWinEvent(h4); }
                }
                HOOK_ACTIVE.store(false, Ordering::Relaxed);
            })
            .ok();
    }
}

pub fn hook_active() -> bool {
    HOOK_ACTIVE.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_increments_and_rejects_stale_observations() {
        let r0 = current_revision();
        let r1 = notify_change("test_fg_switch", true);
        assert!(r1 > r0);
        // Observation from r0 is now stale!
        assert!(is_observation_valid(r0, None).is_err());
        // Observation from current revision is valid!
        assert!(is_observation_valid(r1, None).is_ok());
        let snap = snapshot();
        assert!(snap.sync_events_total >= 1);
        assert!(snap.stale_rejections >= 1);
    }
}
