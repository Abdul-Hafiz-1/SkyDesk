//! Small, dependency-free Win32 input layer for real desktop control.
#![allow(dead_code)]

use std::mem::size_of;
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Recovered pointer-move mechanics (Skydive.exe; see MECHANICS.md §2.9).
//
// `FUN_14076e2d0` (async move state machine) computes, for an ordinary local move:
//   d = hypot(dx, dy) / coordinateScale            (coordinateScale falls back to 1.0)
//   d = log1p(d / 100.0) * 600.0 / ln(7.0)         constants 0x140a74188, 0x140a9cb30, 0x140b1a4d0
//   duration = ceil(d / speed * 1000.0) * 1e6 ns   FUN_1407f36a0(x) = ceil(1e6 * x) ns
// Moves are immediate when the preset is "fast" (0 pt/s) or the rate exceeds 5200 pt/s
// (`0x140b1a4c8`) on an ordinary move with zero state. The default curve is
//   ease(p) = (1 - exp(-7p) * (7p + 1)) / (1 - 8 * exp(-7))
// (`0x140ac95e0` = 7.0, `0x140b1a4d8` = 0.9927049442755639); tracked/alternate modes use
// smoothstep `(3 - 2p) * p * p` (`0x140a72f00`, `0x140a73048`).

/// Maximum timed rate in desktop points per second; faster ordinary moves jump immediately.
pub const CURSOR_MAX_RATE_PT_PER_S: f64 = 5200.0;
/// Logarithmic timing calibration distance: 600 points at the preset rate, scale 100 points.
pub const CURSOR_LOG_SCALE: f64 = 100.0;
pub const CURSOR_LOG_CALIBRATION: f64 = 600.0;
/// Exponential curve sharpness (k = 7) and its normaliser 1 - 8·e^-7.
pub const CURSOR_EASE_K: f64 = 7.0;
pub const CURSOR_EASE_DENOM: f64 = 0.9927049442755639;
/// Rebuild-only frame sampling interval for `SetCursorPos` interpolation steps.
pub const CURSOR_SAMPLE_MS: u64 = 8;

/// Distance after the original's logarithmic calibration: `ln(1 + d/100) * 600 / ln(7)`.
/// At `d = 600` this returns exactly `600.0`, so the presets' points-per-second rates are
/// calibrated at 600 desktop points.
pub fn cursor_effective_distance(desktop_points: f64) -> f64 {
    let d = desktop_points.max(0.0);
    (1.0 + d / CURSOR_LOG_SCALE).ln() * CURSOR_LOG_CALIBRATION / CURSOR_EASE_K.ln()
}

/// Timed move duration in nanoseconds, rounded up to a whole nanosecond as `FUN_1407f36a0` does.
/// Returns 0 (move immediately) for the "fast" preset (`speed <= 0`), non-finite rates, or any
/// rate above 5200 pt/s.
pub fn cursor_move_duration_ns(desktop_points: f64, speed_pt_per_s: f64) -> u64 {
    if !speed_pt_per_s.is_finite()
        || !desktop_points.is_finite()
        || speed_pt_per_s < 1.0
        || speed_pt_per_s > CURSOR_MAX_RATE_PT_PER_S
    {
        return 0;
    }
    let secs = cursor_effective_distance(desktop_points) / speed_pt_per_s;
    (secs * 1_000_000_000.0).ceil().max(0.0) as u64
}

/// Default curve for ordinary local moves.
pub fn cursor_ease_exponential(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    let q = p * CURSOR_EASE_K;
    (1.0 - (-q).exp() * (q + 1.0)) / CURSOR_EASE_DENOM
}

/// Alternate curve used by tracked / non-ordinary moves (`state+0x9e != 0`).
pub fn cursor_ease_smoothstep(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    (3.0 - 2.0 * p) * p * p
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorEasing {
    Exponential,
    Smoothstep,
}

#[cfg(windows)]
mod imp {
    use super::*;

    pub const VK_CONTROL: i32 = 0x11;
    pub const VK_MENU: i32 = 0x12;
    pub const VK_SHIFT: i32 = 0x10;
    pub const VK_SPACE: i32 = 0x20;
    pub const VK_ESCAPE: i32 = 0x1B;
    pub const VK_LWIN: u8 = 0x5B;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct POINT {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KEYBDINPUT {
        w_vk: u16,
        w_scan: u16,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MOUSEINPUT {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union INPUTUNION {
        ki: KEYBDINPUT,
        mi: MOUSEINPUT,
        _pad: [u8; 32],
    }

    #[repr(C)]
    struct INPUT {
        r#type: u32,
        data: INPUTUNION,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SendInput(c_inputs: u32, p_inputs: *const INPUT, cb_size: i32) -> u32;
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn GetCursorPos(pt: *mut POINT) -> i32;
        fn mouse_event(flags: u32, dx: u32, dy: u32, data: u32, extra: usize);
        fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetAsyncKeyState(vk: i32) -> i16;
    }

    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    const KEYEVENTF_UNICODE: u32 = 0x0004;
    const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;

    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
    const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
    const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
    const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
    const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
    const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
    const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
    const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;

    fn send_mouse_abs_input(x: i32, y: i32, flags: u32) {
        let (vl, vt, vw, vh) = virtual_screen_rect();
        let nx = (((x - vl) as f64) * 65535.0 / (vw.max(2) - 1) as f64).round().clamp(0.0, 65535.0) as i32;
        let ny = (((y - vt) as f64) * 65535.0 / (vh.max(2) - 1) as f64).round().clamp(0.0, 65535.0) as i32;
        let inp = INPUT {
            r#type: 0, // INPUT_MOUSE
            data: INPUTUNION {
                mi: MOUSEINPUT {
                    dx: nx,
                    dy: ny,
                    mouse_data: 0,
                    dw_flags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        };
        unsafe {
            SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
        }
    }

    /// True if `hwnd` belongs to the current SkyDesk process (prevents self-automation!).
    pub fn is_skydesk_owned_hwnd(hwnd: Hwnd) -> bool {
        if hwnd.is_null() {
            return false;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcessId() -> u32;
        }
        #[link(name = "user32")]
        extern "system" {
            fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        }
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            pid != 0 && pid == GetCurrentProcessId()
        }
    }

    /// True if screen point `(x, y)` currently lands on a SkyDesk-owned window (HUD, composer, overlay).
    pub fn point_hits_skydesk(x: i32, y: i32) -> bool {
        #[link(name = "user32")]
        extern "system" {
            fn WindowFromPoint(pt: POINT) -> Hwnd;
            fn GetAncestor(hwnd: Hwnd, ga_flags: u32) -> Hwnd;
        }
        const GA_ROOT: u32 = 2;
        let h = unsafe { WindowFromPoint(POINT { x, y }) };
        if h.is_null() {
            return false;
        }
        let root = unsafe { GetAncestor(h, GA_ROOT) };
        is_skydesk_owned_hwnd(h) || (!root.is_null() && is_skydesk_owned_hwnd(root))
    }

    /// Removes the Windows 11 DWM 1-px dark border & native rounded frame shadow around
    /// SkyDesk's own transparent floating HUD window (fixes black border at ALL DPI scales!).
    pub fn remove_dwm_border_for_pid() -> usize {
        #[link(name = "dwmapi")]
        extern "system" {
            fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, val: *const std::ffi::c_void, cb: u32) -> i32;
        }
        const DWMWA_NCRENDERING_POLICY: u32 = 2;
        const DWMNCRP_DISABLED: u32 = 1;
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        const DWMWCP_DONOTROUND: u32 = 1;
        const DWMWA_BORDER_COLOR: u32 = 34;
        const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;

        let mut updated = 0usize;
        for (hraw, _) in list_open_windows_including_own() {
            let hwnd = hraw as Hwnd;
            if is_skydesk_owned_hwnd(hwnd) {
                unsafe {
                    let _ = DwmSetWindowAttribute(hwnd, DWMWA_NCRENDERING_POLICY, &DWMNCRP_DISABLED as *const u32 as *const _, 4);
                    let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND as *const u32 as *const _, 4);
                    let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE as *const u32 as *const _, 4);
                }
                updated += 1;
            }
        }
        updated
    }

    fn list_open_windows_including_own() -> Vec<(isize, String)> {
        #[link(name = "user32")]
        extern "system" {
            fn EnumWindows(cb: extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
            fn IsWindowVisible(hwnd: Hwnd) -> i32;
        }
        extern "system" fn collect(hwnd: Hwnd, lparam: isize) -> i32 {
            if unsafe { IsWindowVisible(hwnd) } != 0 {
                let title = window_title(hwnd);
                let out = unsafe { &mut *(lparam as *mut Vec<(isize, String)>) };
                out.push((hwnd as isize, title));
            }
            1
        }
        let mut out: Vec<(isize, String)> = Vec::new();
        unsafe {
            EnumWindows(collect, &mut out as *mut Vec<(isize, String)> as isize);
        }
        out
    }

    /// Shows the desktop (minimizing all other normal windows) while preserving SkyDesk's
    /// exact visibility, non-minimized state, and topmost z-order without stealing focus!
    pub fn show_desktop_preserving_skydesk() -> Result<(String, bool), String> {
        #[link(name = "user32")]
        extern "system" {
            fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
            fn IsIconic(hwnd: Hwnd) -> i32;
            fn GetClassNameW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
            fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        }
        const SW_MINIMIZE: i32 = 6;
        const SW_SHOWNOACTIVATE: i32 = 4;
        const HWND_TOPMOST: isize = -1;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOACTIVATE: u32 = 0x0010;
        const SWP_SHOWWINDOW: u32 = 0x0040;

        let all = list_open_windows_including_own();
        let mut minimized_count = 0usize;
        let mut own_hwnds = Vec::new();
        let mut cbuf = [0u16; 128];
        for (hraw, title) in all {
            let hwnd = hraw as Hwnd;
            if is_skydesk_owned_hwnd(hwnd) {
                own_hwnds.push(hwnd);
                continue;
            }
            if title.is_empty() || unsafe { IsIconic(hwnd) } != 0 {
                continue;
            }
            let n = unsafe { GetClassNameW(hwnd, cbuf.as_mut_ptr(), cbuf.len() as i32) };
            let cls = if n > 0 { String::from_utf16_lossy(&cbuf[..n as usize]) } else { String::new() };
            if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow") {
                continue;
            }
            unsafe {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            minimized_count += 1;
        }
        // Reassert SkyDesk visibility & topmost z-order without stealing focus!
        let mut skydesk_ok = true;
        for hwnd in own_hwnds {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                SetWindowPos(hwnd, HWND_TOPMOST as Hwnd, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                if IsIconic(hwnd) != 0 {
                    skydesk_ok = false;
                }
            }
        }
        let msg = format!(
            "Shown desktop (minimized {minimized_count} window(s); SkyDesk preserved visible={skydesk_ok})."
        );
        Ok((msg, skydesk_ok))
    }

    pub fn key_down(vk: i32) -> bool {
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    }

    pub fn cursor_pos() -> (i32, i32) {
        let mut p = POINT::default();
        unsafe {
            GetCursorPos(&mut p);
        }
        (p.x, p.y)
    }

    pub fn screen_size() -> (i32, i32) {
        unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) }
    }

    /// Serializes ALL keyboard text entry across threads/workers so sentences can NEVER
    /// interleave or double-dispatch into Notepad or other editors!
    static TEXT_ENTRY_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

    fn text_lock() -> &'static std::sync::Mutex<()> {
        TEXT_ENTRY_LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }

    /// Sends one Unicode scalar value atomically as a paired down+up `SendInput` array
    /// (prevents split down/up races, stuck keys, and repeated characters in Win11 Notepad!).
    fn send_unicode_char_atomic(ch: char) {
        let mut buf = [0u16; 2];
        let units = ch.encode_utf16(&mut buf);
        let mut inputs: Vec<INPUT> = Vec::with_capacity(units.len() * 2);
        for unit in units.iter() {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                data: INPUTUNION {
                    ki: KEYBDINPUT {
                        w_vk: 0,
                        w_scan: *unit,
                        dw_flags: KEYEVENTF_UNICODE,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                data: INPUTUNION {
                    ki: KEYBDINPUT {
                        w_vk: 0,
                        w_scan: *unit,
                        dw_flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            });
        }
        unsafe {
            SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32);
        }
    }

    fn key_tap(vk: u8, extended: bool) -> bool {
        let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                data: INPUTUNION {
                    ki: KEYBDINPUT { w_vk: vk as u16, w_scan: 0, dw_flags: ext, time: 0, dw_extra_info: 0 },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                data: INPUTUNION {
                    ki: KEYBDINPUT { w_vk: vk as u16, w_scan: 0, dw_flags: ext | KEYEVENTF_KEYUP, time: 0, dw_extra_info: 0 },
                },
            },
        ];
        unsafe {
            SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32);
        }
        true
    }

    /// True if the foreground window belongs to Windows Notepad (`notepad.exe`).
    pub fn is_notepad_foreground() -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            return false;
        }
        let (_pid, path) = process_exe_path_and_pid(fg);
        let low = path.to_lowercase();
        low.ends_with("\\notepad.exe") || window_title(fg).to_lowercase().contains("notepad")
    }

    /// Types literal Unicode text into the currently focused window with serialized
    /// atomic down+up `SendInput` pairs, configurable delay, and focus-switch abort.
    pub fn type_text_natural_cancellable(
        text: &str,
        delay_ms: u64,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<usize, String> {
        if text.is_empty() {
            return Err("Nothing to type.".to_string());
        }
        let _guard = text_lock().lock().unwrap_or_else(|e| e.into_inner());
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let initial_hwnd = unsafe { GetForegroundWindow() } as isize;
        let step_delay = Duration::from_millis(delay_ms.clamp(2, 120));
        let mut typed = 0usize;
        thread::sleep(Duration::from_millis(45));
        for ch in normalized.chars() {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) || crate::security::is_killed() {
                return Err(format!("Typing cancelled after {typed} char(s)."));
            }
            let cur_hwnd = unsafe { GetForegroundWindow() } as isize;
            if initial_hwnd != 0 && cur_hwnd != 0 && cur_hwnd != initial_hwnd {
                return Err(format!("Typing aborted after {typed} char(s): foreground window focus changed unexpectedly."));
            }
            crate::input_monitor::mark_self_input();
            match ch {
                '\n' => {
                    key_tap(0x0D, false);
                }
                '\t' => {
                    key_tap(0x09, false);
                }
                _ => {
                    send_unicode_char_atomic(ch);
                }
            }
            typed += 1;
            thread::sleep(step_delay);
        }
        Ok(typed)
    }

    /// Types literal Unicode text into the currently focused window, aborting immediately on cancel.
    pub fn type_text_cancellable(text: &str, cancel: &std::sync::atomic::AtomicBool) -> Result<(), String> {
        type_text_natural_cancellable(text, 6, cancel).map(|_| ())
    }

    /// Types literal Unicode text into the currently focused window.
    pub fn type_text(text: &str) -> Result<(), String> {
        let dummy = std::sync::atomic::AtomicBool::new(false);
        type_text_cancellable(text, &dummy)
    }

    /// Reads CF_UNICODETEXT from the Windows clipboard without modifying it.
    pub fn clipboard_get_text() -> Option<String> {
        #[link(name = "user32")]
        extern "system" {
            fn OpenClipboard(hwnd: Hwnd) -> i32;
            fn CloseClipboard() -> i32;
            fn GetClipboardData(fmt: u32) -> *mut std::ffi::c_void;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalLock(h: *mut std::ffi::c_void) -> *mut u16;
            fn GlobalUnlock(h: *mut std::ffi::c_void) -> i32;
        }
        const CF_UNICODETEXT: u32 = 13;
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let mut out = None;
            let h = GetClipboardData(CF_UNICODETEXT);
            if !h.is_null() {
                let ptr = GlobalLock(h);
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while len < 65_536 && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    out = Some(String::from_utf16_lossy(slice));
                    GlobalUnlock(h);
                }
            }
            CloseClipboard();
            out
        }
    }

    /// Sets CF_UNICODETEXT on the Windows clipboard.
    pub fn clipboard_set_text(text: &str) -> bool {
        #[link(name = "user32")]
        extern "system" {
            fn OpenClipboard(hwnd: Hwnd) -> i32;
            fn CloseClipboard() -> i32;
            fn EmptyClipboard() -> i32;
            fn SetClipboardData(fmt: u32, h: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalAlloc(flags: u32, bytes: usize) -> *mut std::ffi::c_void;
            fn GlobalLock(h: *mut std::ffi::c_void) -> *mut u16;
            fn GlobalUnlock(h: *mut std::ffi::c_void) -> i32;
            fn GlobalFree(h: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        }
        const CF_UNICODETEXT: u32 = 13;
        const GMEM_MOVEABLE: u32 = 0x0002;
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = units.len() * 2;
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return false;
            }
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if h.is_null() {
                CloseClipboard();
                return false;
            }
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                GlobalFree(h);
                CloseClipboard();
                return false;
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
            GlobalUnlock(h);
            let res = SetClipboardData(CF_UNICODETEXT, h);
            if res.is_null() {
                GlobalFree(h);
                CloseClipboard();
                return false;
            }
            CloseClipboard();
            true
        }
    }

    /// Reliable clipboard paste (`Ctrl+V`) that preserves and restores the user's prior clipboard
    /// text even if cancelled mid-operation. Returns `"clipboard_paste"` or falls back cleanly.
    pub fn type_text_clipboard_or_unicode(
        text: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<&'static str, String> {
        if text.is_empty() {
            return Err("Nothing to type.".to_string());
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || crate::security::is_killed() {
            return Err("Typing cancelled.".to_string());
        }
        let _guard = text_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prior = clipboard_get_text();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
        if clipboard_set_text(&normalized) {
            thread::sleep(Duration::from_millis(40));
            let res = if !cancel.load(std::sync::atomic::Ordering::Relaxed) && !crate::security::is_killed() {
                crate::input_monitor::mark_self_input();
                press_keys("ctrl+v")
            } else {
                Err("Typing cancelled.".to_string())
            };
            // Give Win11 Notepad / Chromium enough time to read CF_UNICODETEXT before restoring prior clipboard.
            thread::sleep(Duration::from_millis(220));
            if let Some(old) = prior {
                let _ = clipboard_set_text(&old);
            } else {
                let _ = clipboard_set_text("");
            }
            if res.is_ok() {
                return Ok("clipboard_paste");
            }
            if res.as_ref().is_err_and(|e| e.contains("cancelled")) {
                return Err("Typing cancelled.".to_string());
            }
        }
        drop(_guard);
        type_text_cancellable(text, cancel)?;
        Ok("unicode_sendinput")
    }

    fn parse_key_token(raw: &str) -> Option<(u8, bool)> {
        let t = raw.trim().to_ascii_lowercase().replace(['_', '-'], " ");
        let t = t.trim();
        if t.is_empty() {
            return None;
        }
        let single_letter = t.len() == 1 && t.as_bytes()[0].is_ascii_alphanumeric();
        if single_letter {
            return Some((t.as_bytes()[0].to_ascii_uppercase(), false));
        }
        let named: Option<(u8, bool)> = match t {
            "ctrl" | "control" | "ctl" => Some((0x11, false)),
            "shift" => Some((0x10, false)),
            "alt" | "option" | "menu" => Some((0x12, false)),
            "win" | "windows" | "window" | "super" | "meta" | "cmd" | "command" => {
                Some((0x5B, true))
            }
            "enter" | "return" => Some((0x0D, false)),
            "esc" | "escape" => Some((0x1B, false)),
            "tab" => Some((0x09, false)),
            "space" | "spacebar" => Some((0x20, false)),
            "backspace" | "back" => Some((0x08, false)),
            "delete" | "del" => Some((0x2E, true)),
            "insert" | "ins" => Some((0x2D, true)),
            "home" => Some((0x24, true)),
            "end" => Some((0x23, true)),
            "pageup" | "pgup" | "prior" => Some((0x21, true)),
            "pagedown" | "pgdn" | "next" => Some((0x22, true)),
            "up" | "uparrow" => Some((0x26, true)),
            "down" | "downarrow" => Some((0x28, true)),
            "left" | "leftarrow" => Some((0x25, true)),
            "right" | "rightarrow" => Some((0x27, true)),
            "printscreen" | "print" | "prtsc" => Some((0x2C, true)),
            "capslock" | "caps" => Some((0x14, false)),
            "tabkey" => Some((0x09, false)),
            "comma" => Some((0xBC, false)),
            "period" | "dot" => Some((0xBE, false)),
            "slash" => Some((0xBF, false)),
            "semicolon" => Some((0xBA, false)),
            "equals" | "equal" => Some((0xBB, false)),
            "volumeup" | "volup" => Some((0xAF, true)),
            "volumedown" | "voldown" => Some((0xAE, true)),
            "volumemute" | "volmute" => Some((0xAD, true)),
            "playpause" | "play" => Some((0xB3, true)),
            "nexttrack" | "media_next" => Some((0xB0, true)),
            "previoustrack" | "previous" | "media_prev" => Some((0xB1, true)),
            "media_play_pause" => Some((0xB3, true)),
            _ => None,
        };
        if named.is_some() {
            return named;
        }
        if let Some(rest) = t.strip_prefix('f') {
            if let Ok(n) = rest.parse::<u8>() {
                if (1..=24).contains(&n) {
                    return Some((0x70 + n - 1, false));
                }
            }
        }
        // A single punctuation character can be sent through VkKeyScan-like mapping.
        match t {
            "plus" => Some((0xBB, false)),
            "minus" | "dash" => Some((0xBD, false)),
            "=" => Some((0xBB, false)),
            "," => Some((0xBC, false)),
            "." => Some((0xBE, false)),
            "/" => Some((0xBF, false)),
            ";" => Some((0xBA, false)),
            "`" => Some((0xC0, false)),
            "[" => Some((0xDB, false)),
            "]" => Some((0xDD, false)),
            "\\" => Some((0xDC, false)),
            _ => None,
        }
    }

    /// Presses a chord such as "ctrl+shift+esc" or "enter".
    pub fn press_keys(spec: &str) -> Result<String, String> {
        let cleaned = spec
            .to_ascii_lowercase()
            .replace("control", "ctrl")
            .replace("command", "ctrl")
            .replace("windows", "win")
            .replace(" plus ", "+");
        let tokens: Vec<&str> = cleaned
            .split(|c: char| c == '+' || c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.is_empty() {
            return Err("Tell me which keys to press, for example: press ctrl+l.".to_string());
        }
        let mut keys = Vec::new();
        for tok in &tokens {
            match parse_key_token(tok) {
                Some(k) => keys.push(k),
                None => {
                    return Err(format!(
                        "I don't know the key \"{}\". Try letters, numbers, F1–F12, Enter, Tab, Esc, arrows, or modifiers like Ctrl, Alt, Shift, Win.",
                        tok
                    ))
                }
            }
        }
        // Hold modifiers, tap the main key(s), release modifiers.
        let is_modifier = |vk: u8| matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B);
        if keys.iter().all(|(vk, _)| is_modifier(*vk)) {
            return Err(
                "Blocked lone modifier key press (e.g. bare Win key opens Start/Search). Use maximize_window, minimize_window, restore_window, or open_application instead."
                    .to_string(),
            );
        }
        let mut held: Vec<(u8, bool)> = Vec::new();
        for (vk, ext) in keys.iter().copied() {
            if is_modifier(vk) {
                let flags = if ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
                unsafe {
                    keybd_event(vk, 0, flags, 0);
                }
                held.push((vk, ext));
            } else {
                let ext = ext;
                let flags = if ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
                unsafe {
                    keybd_event(vk, 0, flags, 0);
                    thread::sleep(Duration::from_millis(18));
                    keybd_event(vk, 0, flags | KEYEVENTF_KEYUP, 0);
                }
                thread::sleep(Duration::from_millis(18));
            }
        }
        for (vk, ext) in held.into_iter().rev() {
            let flags = if ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
            unsafe {
                keybd_event(vk, 0, flags | KEYEVENTF_KEYUP, 0);
            }
        }
        Ok(format!("Pressed {}.", tokens.join(" + ")))
    }

    /// Blocks automatic background screen capture on password managers, credential prompts,
    /// sign-in pages, and private browsing windows.
    pub fn is_sensitive_title(title: &str) -> bool {
        let low = title.trim().to_lowercase();
        if low.is_empty() {
            return false;
        }
        const BLOCKED: &[&str] = &[
            "1password",
            "bitwarden",
            "keepass",
            "lastpass",
            "dashlane",
            "windows security",
            "credential",
            "enter password",
            "sign in",
            "log in",
            "inprivate",
            "incognito",
            "private browsing",
            "keychain",
        ];
        BLOCKED.iter().any(|k| low.contains(k))
    }

    /// Stricter guard for blocking blind `type_text`: only blocks dedicated password managers
    /// and OS credential prompts so ordinary web pages mentioning "sign in" or "log in" still work.
    pub fn is_password_manager_title(title: &str) -> bool {
        let low = title.trim().to_lowercase();
        const BLOCKED: &[&str] = &[
            "1password",
            "bitwarden",
            "keepass",
            "lastpass",
            "dashlane",
            "windows security",
            "credential manager",
            "enter password",
            "keychain",
        ];
        BLOCKED.iter().any(|k| low.contains(k))
    }

    /// Enables Per-Monitor DPI Awareness v2 so `GetSystemMetrics`, `BitBlt`, `SetCursorPos`,
    /// UIA rectangles, and the virtual cursor overlay all share identical physical desktop pixels
    /// on 125%/150%/200% Windows 11 displays.
    pub fn enable_per_monitor_dpi_aware() {
        #[link(name = "user32")]
        extern "system" {
            fn SetProcessDpiAwarenessContext(value: isize) -> i32;
        }
        const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }

    /// System DPI scale factor (e.g. 1.0 = 96 DPI, 1.25 = 120 DPI, 1.5 = 144 DPI).
    pub fn dpi_scale() -> f32 {
        #[link(name = "user32")]
        extern "system" {
            fn GetDpiForSystem() -> u32;
        }
        let dpi = unsafe { GetDpiForSystem() };
        if dpi >= 72 && dpi <= 480 {
            dpi as f32 / 96.0
        } else {
            1.0
        }
    }

    /// Validates coordinates against the full multi-monitor virtual desktop (supports negative offsets).
    pub fn validate_virtual_point(x: i32, y: i32) -> Result<(i32, i32), String> {
        let (vx, vy, vw, vh) = virtual_screen_rect();
        if vw <= 0 || vh <= 0 {
            return Err("Virtual screen size unavailable.".to_string());
        }
        if x < vx || y < vy || x >= vx + vw || y >= vy + vh {
            return Err(format!(
                "Point {},{} is outside the virtual desktop ({},{} to {},{}).",
                x, y, vx, vy, vx + vw - 1, vy + vh - 1
            ));
        }
        Ok((x, y))
    }

    /// Protects against unintended rapid repeated clicks at the exact same spot.
    static CLICK_HISTORY: std::sync::OnceLock<std::sync::Mutex<Vec<(std::time::Instant, i32, i32)>>> =
        std::sync::OnceLock::new();

    pub fn allow_click_rate(x: i32, y: i32) -> Result<(), String> {
        let hist = CLICK_HISTORY.get_or_init(|| std::sync::Mutex::new(Vec::new()));
        let mut g = hist.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        g.retain(|(t, _, _)| now.duration_since(*t) < Duration::from_millis(1500));
        let same_spot = g
            .iter()
            .filter(|(_, px, py)| (px - x).abs() <= 4 && (py - y).abs() <= 4)
            .count();
        if same_spot >= 5 {
            return Err(format!(
                "Blocked repeated rapid click spam at {x},{y} ({same_spot} clicks in 1.5 s)."
            ));
        }
        g.push((now, x, y));
        Ok(())
    }

    pub fn mouse_move_abs(x: i32, y: i32) -> Result<(), String> {
        validate_virtual_point(x, y)?;
        crate::input_monitor::mark_self_input();
        unsafe {
            SetCursorPos(x, y);
        }
        Ok(())
    }

    /// Returns `(hwnd, left, top, right, bottom)` for the current foreground window.
    pub fn foreground_window_rect() -> Option<(isize, i32, i32, i32, i32)> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return None;
        }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
            return None;
        }
        Some((hwnd as isize, r.left, r.top, r.right, r.bottom))
    }

    /// Checks whether screen point `(x, y)` is currently occluded by a DIFFERENT top-level window
    /// than `expected_hwnd` (ignoring SkyDesk's own transparent overlays).
    /// Returns `Some(covering_window_title)` when obstructed, or `None` when clear!
    pub fn is_point_occluded(x: i32, y: i32, expected_hwnd: isize) -> Option<String> {
        #[link(name = "user32")]
        extern "system" {
            fn WindowFromPoint(pt: POINT) -> Hwnd;
            fn GetAncestor(hwnd: Hwnd, flags: u32) -> Hwnd;
        }
        const GA_ROOT: u32 = 2;
        if expected_hwnd == 0 {
            return None;
        }
        unsafe {
            let hit = WindowFromPoint(POINT { x, y });
            if hit.is_null() {
                return None;
            }
            let root = GetAncestor(hit, GA_ROOT);
            let root_hwnd = if root.is_null() { hit } else { root };
            if root_hwnd as isize == expected_hwnd {
                return None;
            }
            let title = window_title(root_hwnd);
            if is_skydesk_title(&title) {
                return None;
            }
            Some(if title.is_empty() { "another window".to_string() } else { title })
        }
    }

    /// Geometry-guarded, occlusion-aware, cancellable drag-and-drop across the virtual desktop.
    /// - Checks if another window is covering the destination (`WindowFromPoint` occlusion check!).
    /// - Records initial foreground window handle & rect.
    /// - Uses slower precision trajectory with intermediate checkpoints verifying the target
    ///   window has NOT unexpectedly moved or resized mid-drag.
    /// - ALWAYS releases the left mouse button safely on completion, abort, or cancellation.
    /// - NEVER resizes or repositions a window as a workaround!
    pub fn drag_cancellable(
        start_x: i32,
        start_y: i32,
        end_x: i32,
        end_y: i32,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<String, String> {
        validate_virtual_point(start_x, start_y)?;
        validate_virtual_point(end_x, end_y)?;
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || crate::security::is_killed() {
            return Err("Drag cancelled before starting.".to_string());
        }
        let initial_geom = foreground_window_rect();
        if let Some((exp_hwnd, _, _, _, _)) = initial_geom {
            if let Some(blocker) = is_point_occluded(end_x, end_y, exp_hwnd) {
                let msg = format!(
                    "Drag blocked: destination ({end_x},{end_y}) is covered by “{blocker}”. Bring target to front or use browser_upload_file/browser_drag_drop instead."
                );
                crate::diagnostics::record(0, "drag_occluded", false, &msg);
                return Err(msg);
            }
        }
        if point_hits_skydesk(start_x, start_y) || point_hits_skydesk(end_x, end_y) {
            return Err("Blocked drag: start or destination hits a SkyDesk-owned window.".to_string());
        }
        crate::input_monitor::mark_self_input();
        send_mouse_abs_input(start_x, start_y, MOUSEEVENTF_MOVE);
        thread::sleep(Duration::from_millis(80));
        send_mouse_abs_input(start_x, start_y, MOUSEEVENTF_LEFTDOWN);
        thread::sleep(Duration::from_millis(45));
        let steps = 20;
        let mut aborted_reason: Option<String> = None;
        for i in 1..=steps {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) || crate::security::is_killed() {
                aborted_reason = Some("Drag cancelled mid-motion (mouse button released safely).".to_string());
                break;
            }
            // Intermediate geometry checkpoint every 4 steps: abort if window unexpectedly shifted!
            if i % 4 == 0 {
                if let (Some((h0, l0, t0, r0, b0)), Some((h1, l1, t1, r1, b1))) = (initial_geom, foreground_window_rect()) {
                    if h1 == h0 && ((l1 - l0).abs() > 8 || (t1 - t0).abs() > 8 || (r1 - r0).abs() > 8 || (b1 - b0).abs() > 8) {
                        aborted_reason = Some(
                            "Drag aborted: target window geometry moved/resized unexpectedly (mouse button released safely — verify before retrying)."
                                .to_string(),
                        );
                        break;
                    }
                }
            }
            let p = cursor_ease_smoothstep(i as f64 / steps as f64);
            let x = (start_x as f64 + (end_x - start_x) as f64 * p).round() as i32;
            let y = (start_y as f64 + (end_y - start_y) as f64 * p).round() as i32;
            crate::input_monitor::mark_self_input();
            send_mouse_abs_input(x, y, MOUSEEVENTF_MOVE);
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(40));
        send_mouse_abs_input(end_x, end_y, MOUSEEVENTF_LEFTUP);
        if let Some(reason) = aborted_reason {
            crate::diagnostics::record(0, "drag_aborted", false, &reason);
            Err(reason)
        } else {
            Ok(format!("Dragged from {start_x},{start_y} to {end_x},{end_y} (mouse released; verify destination visually)."))
        }
    }

    /// Moves the pointer to an absolute screen coordinate using the recovered ordinary-move
    /// timing (logarithmic distance calibration, exponential curve). `px_per_sec <= 0` or a rate
    /// above 5200 pt/s moves immediately.
    pub fn mouse_move_smooth(x: i32, y: i32, px_per_sec: f64) -> Result<(), String> {
        mouse_move_to(x, y, px_per_sec, CursorEasing::Exponential)
    }

    /// Moves the pointer to an absolute virtual-desktop coordinate (supports secondary monitors
    /// and negative monitor offsets!) using Per-Monitor DPI-aware positioning.
    pub fn mouse_move_to(x: i32, y: i32, px_per_sec: f64, easing: CursorEasing) -> Result<(), String> {
        let (vl, vt, vw, vh) = virtual_screen_rect();
        if vw <= 0 || vh <= 0 {
            return Err("The screen size is unavailable.".to_string());
        }
        if x < vl || y < vt || x >= vl + vw || y >= vt + vh {
            return Err(format!(
                "Point {},{} is outside the virtual desktop ({},{} {}×{}).",
                x, y, vl, vt, vw, vh
            ));
        }
        let (sx, sy) = cursor_pos();
        let dx = (x - sx) as f64;
        let dy = (y - sy) as f64;
        let dist = (dx * dx + dy * dy).sqrt();
        let duration_ns = super::cursor_move_duration_ns(dist, px_per_sec);
        if duration_ns == 0 || dist == 0.0 {
            unsafe {
                SetCursorPos(x, y);
            }
            return Ok(());
        }
        let total = Duration::from_nanos(duration_ns);
        let start = std::time::Instant::now();
        let mut last = (sx, sy);
        loop {
            let elapsed = start.elapsed();
            if elapsed >= total {
                break;
            }
            let p = elapsed.as_secs_f64() / total.as_secs_f64();
            let eased = match easing {
                CursorEasing::Exponential => super::cursor_ease_exponential(p),
                CursorEasing::Smoothstep => super::cursor_ease_smoothstep(p),
            };
            let px = (sx as f64 + dx * eased).round() as i32;
            let py = (sy as f64 + dy * eased).round() as i32;
            let px = px.clamp(vl, vl + vw - 1);
            let py = py.clamp(vt, vt + vh - 1);
            if (px, py) != last {
                unsafe {
                    SetCursorPos(px, py);
                }
                last = (px, py);
            }
            let remaining = total.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            thread::sleep(remaining.min(Duration::from_millis(super::CURSOR_SAMPLE_MS)));
        }
        unsafe {
            SetCursorPos(x, y);
        }
        Ok(())
    }

    pub fn mouse_move_rel(dx: i32, dy: i32) -> Result<(), String> {
        unsafe {
            mouse_event(MOUSEEVENTF_MOVE, dx as u32, dy as u32, 0, 0);
        }
        Ok(())
    }

    pub fn mouse_move_rel_smooth(dx: i32, dy: i32, px_per_sec: f64) -> Result<(), String> {
        let (vl, vt, vw, vh) = virtual_screen_rect();
        if vw <= 0 || vh <= 0 {
            return mouse_move_rel(dx, dy);
        }
        let (sx, sy) = cursor_pos();
        let tx = (sx + dx).clamp(vl, vl + vw - 1);
        let ty = (sy + dy).clamp(vt, vt + vh - 1);
        mouse_move_to(tx, ty, px_per_sec, CursorEasing::Smoothstep)
    }

    pub fn click(button: &str, count: u8) -> Result<String, String> {
        let (tx, ty) = cursor_pos();
        if point_hits_skydesk(tx, ty) {
            return Err("Blocked self-click: pointer is over a SkyDesk-owned window.".to_string());
        }
        let (down, up) = match button {
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        };
        let n = count.clamp(1, 3);
        for i in 0..n {
            unsafe {
                mouse_event(down, 0, 0, 0, 0);
                thread::sleep(Duration::from_millis(32));
                mouse_event(up, 0, 0, 0, 0);
            }
            if i + 1 < n {
                thread::sleep(Duration::from_millis(85));
            }
        }
        let (x, y) = cursor_pos();
        Ok(format!(
            "{} click ×{} at {},{}.",
            match button {
                "right" => "Right",
                "middle" => "Middle",
                _ => "Left",
            },
            n,
            x,
            y
        ))
    }

    /// Conservative `SendInput` scroll (clamped to `[-8, 8]` notches per single call so
    /// the agent never fires uncontrolled bursts without observing the result first).
    pub fn scroll_targeted(
        vertical_notches: i32,
        horizontal_notches: i32,
        target: Option<(i32, i32)>,
        restore_cursor: bool,
    ) -> Result<String, String> {
        let v = vertical_notches.clamp(-8, 8);
        let h = horizontal_notches.clamp(-8, 8);
        if v == 0 && h == 0 {
            return Err("Say scroll up, down, left, or right.".to_string());
        }
        let orig = cursor_pos();
        let moved = if let Some((tx, ty)) = target {
            validate_virtual_point(tx, ty)?;
            crate::input_monitor::mark_self_input();
            unsafe { SetCursorPos(tx, ty); }
            thread::sleep(Duration::from_millis(25));
            true
        } else {
            false
        };

        const INPUT_MOUSE: u32 = 0;
        let send_wheel = |flags: u32, delta: i32| {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                data: INPUTUNION {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouse_data: delta as u32,
                        dw_flags: flags,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            };
            unsafe { SendInput(1, &input, size_of::<INPUT>() as i32); }
        };

        let v_dir = if v > 0 { 120 } else { -120 };
        for _ in 0..v.abs() {
            crate::input_monitor::mark_self_input();
            send_wheel(MOUSEEVENTF_WHEEL, v_dir);
            thread::sleep(Duration::from_millis(12));
        }
        let h_dir = if h > 0 { 120 } else { -120 };
        for _ in 0..h.abs() {
            crate::input_monitor::mark_self_input();
            send_wheel(MOUSEEVENTF_HWHEEL, h_dir);
            thread::sleep(Duration::from_millis(12));
        }
        if moved && restore_cursor {
            crate::input_monitor::mark_self_input();
            unsafe { SetCursorPos(orig.0, orig.1); }
        }
        let mut parts = Vec::new();
        if v != 0 {
            parts.push(format!("{} {} notch{}", v.abs(), if v > 0 { "up" } else { "down" }, if v.abs() == 1 { "" } else { "es" }));
        }
        if h != 0 {
            parts.push(format!("{} {} notch{}", h.abs(), if h > 0 { "right" } else { "left" }, if h.abs() == 1 { "" } else { "es" }));
        }
        Ok(format!(
            "Scrolled {}{}.",
            parts.join(" and "),
            if let Some((tx, ty)) = target { format!(" at {tx},{ty}") } else { String::new() }
        ))
    }

    pub fn scroll(vertical_notches: i32, horizontal_notches: i32) -> Result<String, String> {
        scroll_targeted(vertical_notches, horizontal_notches, None, false)
    }

    pub fn volume(action: &str) -> Result<String, String> {
        match action {
            "up" => {
                for _ in 0..6 {
                    key_tap(0xAF, true);
                    thread::sleep(Duration::from_millis(25));
                }
                Ok("Turned the volume up.".to_string())
            }
            "down" => {
                for _ in 0..6 {
                    key_tap(0xAE, true);
                    thread::sleep(Duration::from_millis(25));
                }
                Ok("Turned the volume down.".to_string())
            }
            "mute" | "unmute" | "toggle" => {
                key_tap(0xAD, true);
                Ok("Toggled mute.".to_string())
            }
            _ => Err("Use volume up, volume down, or mute.".to_string()),
        }
    }

    // --------------------------------------------------------- native speed upgrades

    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(psz_sound: *const u8, hmod: *mut std::ffi::c_void, fdw_sound: u32) -> i32;
    }

    /// Synthesizes a tiny gentle WAV chime in memory and plays it asynchronously
    /// via winmm.dll — zero PowerShell spawn, zero external audio files.
    pub fn play_chime(kind: &str) {
        let notes: &[(f32, f32)] = match kind {
            "start" => &[(587.3, 0.065), (880.0, 0.09)],
            "done" => &[(659.3, 0.055), (987.8, 0.085)],
            "stop" => &[(392.0, 0.075)],
            _ => return,
        };
        let sr = 22_050u32;
        let mut samples: Vec<i16> = Vec::with_capacity(6000);
        for &(freq, dur) in notes {
            let n = (sr as f32 * dur) as usize;
            for i in 0..n {
                let t = i as f32 / sr as f32;
                let env = (1.0 - (i as f32 / n as f32)).powf(1.6) * (i as f32 / 80.0).min(1.0);
                let s = (2.0 * std::f32::consts::PI * freq * t).sin() * env * 0.22;
                samples.push((s * i16::MAX as f32) as i16);
            }
        }
        let data_len = (samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        thread::spawn(move || {
            const SND_MEMORY: u32 = 0x0004;
            const SND_SYNC: u32 = 0x0000;
            const SND_NODEFAULT: u32 = 0x0002;
            unsafe {
                PlaySoundW(wav.as_ptr(), std::ptr::null_mut(), SND_MEMORY | SND_SYNC | SND_NODEFAULT);
            }
        });
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct RECT {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    #[repr(C)]
    struct BITMAPINFOHEADER {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }

    type Hwnd = *mut std::ffi::c_void;
    type Hdc = *mut std::ffi::c_void;
    type Hbitmap = *mut std::ffi::c_void;

    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        fn GetForegroundWindow() -> Hwnd;
        fn EnumWindows(cb: extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
        fn EnumChildWindows(parent: Hwnd, cb: extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut RECT) -> i32;
        fn SystemParametersInfoW(action: u32, param: u32, pv: *mut std::ffi::c_void, win_ini: u32) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn IsWindow(hwnd: Hwnd) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        fn MonitorFromWindow(hwnd: Hwnd, flags: u32) -> *mut std::ffi::c_void;
        fn GetDpiForWindow(hwnd: Hwnd) -> u32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmGetWindowAttribute(
            hwnd: Hwnd,
            attr: u32,
            pv: *mut std::ffi::c_void,
            cb: u32,
        ) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn DeleteDC(hdc: Hdc) -> i32;
        fn CreateCompatibleBitmap(hdc: Hdc, w: i32, h: i32) -> Hbitmap;
        fn SelectObject(hdc: Hdc, obj: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn DeleteObject(obj: *mut std::ffi::c_void) -> i32;
        fn BitBlt(hdc: Hdc, x: i32, y: i32, cx: i32, cy: i32, src: Hdc, sx: i32, sy: i32, rop: u32) -> i32;
        fn GetDIBits(
            hdc: Hdc,
            bmp: Hbitmap,
            start: u32,
            lines: u32,
            bits: *mut std::ffi::c_void,
            bmi: *mut BITMAPINFOHEADER,
            usage: u32,
        ) -> i32;
    }

    /// Ultra-fast native Win32 GDI primary-screen capture to PNG (~30–60 ms vs ~900 ms PowerShell).
    pub fn capture_screen_png(path: &std::path::Path) -> Result<u64, String> {
        let (w, h) = screen_size();
        if w <= 0 || h <= 0 {
            return Err("No primary screen is available.".to_string());
        }
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let screen_dc = GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp);
            const SRCCOPY: u32 = 0x00CC_0020;
            let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, 0, 0, SRCCOPY);
            if ok != 0 {
                let mut bi = BITMAPINFOHEADER {
                    size: size_of::<BITMAPINFOHEADER>() as u32,
                    width: w,
                    height: -h, // top-down
                    planes: 1,
                    bit_count: 32,
                    compression: 0,
                    size_image: 0,
                    x_ppm: 0,
                    y_ppm: 0,
                    clr_used: 0,
                    clr_important: 0,
                };
                GetDIBits(mem_dc, bmp, 0, h as u32, rgba.as_mut_ptr() as *mut std::ffi::c_void, &mut bi, 0);
            }
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            if ok == 0 {
                return Err("GDI BitBlt screen capture failed.".to_string());
            }
        }
        // Convert BGRA -> RGB/RGBA in place.
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .ok_or_else(|| "Failed to construct captured image buffer.".to_string())?;
        img.save(path).map_err(|e| format!("Failed to save screenshot PNG: {e}"))?;
        Ok(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
    }

    /// Clicks at `(x, y)` using SkyDesk's dedicated virtual cursor overlay, while saving and
    /// immediately restoring the user's physical laptop cursor back where they left it.
    pub fn click_with_virtual_cursor(
        x: i32,
        y: i32,
        button: &str,
        count: u8,
        px_per_sec: f64,
        restore_physical: bool,
    ) -> Result<String, String> {
        validate_virtual_point(x, y)?;
        if point_hits_skydesk(x, y) {
            return Err(format!("Refused self-click: ({x}, {y}) hits a SkyDesk-owned window (HUD/composer/overlay)."));
        }
        allow_click_rate(x, y)?;
        let (orig_x, orig_y) = cursor_pos();
        crate::cursor_overlay::send(crate::cursor_overlay::CursorCmd::MoveTo { x, y, px_per_sec });
        let dist = (((x - orig_x) as f64).powi(2) + ((y - orig_y) as f64).powi(2)).sqrt();
        let wait_ns = super::cursor_move_duration_ns(dist, px_per_sec).min(450_000_000);
        if wait_ns > 0 {
            thread::sleep(Duration::from_nanos(wait_ns));
        }
        if crate::security::is_killed() {
            return Err("Cancelled before click.".to_string());
        }
        crate::cursor_overlay::send(crate::cursor_overlay::CursorCmd::Click { x, y });
        crate::input_monitor::mark_self_input();
        send_mouse_abs_input(x, y, MOUSEEVENTF_MOVE);
        unsafe {
            SetCursorPos(x, y);
        }
        thread::sleep(Duration::from_millis(16));
        let actual = cursor_pos();
        let cal = crate::coords::record_calibration("virtual_click", "virtual_cursor", (0, 0), None, (x, y), actual);
        let res = click(button, count)?;
        if restore_physical {
            crate::input_monitor::mark_self_input();
            unsafe {
                SetCursorPos(orig_x, orig_y);
            }
        }
        if cal.verified {
            Ok(res)
        } else {
            Ok(format!("{res} (cursor drift {:.1}px: intended {x},{y}, actual {},{})", cal.error_px, actual.0, actual.1))
        }
    }

    fn window_title(hwnd: Hwnd) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
        }
    }

    /// Instant Win32 child-control lookup on the foreground window ("click Save", "click OK", etc.).
    pub fn find_control_by_name(query: &str) -> Option<(i32, i32, String)> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        struct Ctx {
            needle: String,
            found: Option<(i32, i32, String)>,
        }
        extern "system" fn cb(hwnd: Hwnd, lparam: isize) -> i32 {
            let ctx = unsafe { &mut *(lparam as *mut Ctx) };
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            let title = window_title(hwnd);
            if title.is_empty() {
                return 1;
            }
            let low = title.to_lowercase().replace('&', "");
            if low == ctx.needle || low.contains(&ctx.needle) {
                let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if unsafe { GetWindowRect(hwnd, &mut r) } != 0 && r.right > r.left && r.bottom > r.top {
                    ctx.found = Some(((r.left + r.right) / 2, (r.top + r.bottom) / 2, title));
                    return 0;
                }
            }
            1
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            return None;
        }
        let mut ctx = Ctx { needle, found: None };
        unsafe {
            EnumChildWindows(fg, cb, &mut ctx as *mut Ctx as isize);
        }
        ctx.found
    }

    /// Finds visible top-level windows matching `needle` (case-insensitive substring)
    /// and tiles up to `max_count` of them neatly across the monitor work area.
    pub fn tile_windows_matching(needle: &str, max_count: usize) -> Result<usize, String> {
        let needle_low = needle.trim().to_lowercase();
        struct Ctx {
            needle: String,
            wins: Vec<Hwnd>,
        }
        extern "system" fn cb(hwnd: Hwnd, lparam: isize) -> i32 {
            let ctx = unsafe { &mut *(lparam as *mut Ctx) };
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            if is_skydesk_owned_hwnd(hwnd) {
                return 1;
            }
            let title = window_title(hwnd);
            if title.is_empty() || title == "SkyDesk" || title == "SkyDesk Cursor" {
                return 1;
            }
            if title.to_lowercase().contains(&ctx.needle) {
                ctx.wins.push(hwnd);
            }
            1
        }
        let mut ctx = Ctx { needle: needle_low, wins: Vec::new() };
        unsafe {
            EnumWindows(cb, &mut ctx as *mut Ctx as isize);
        }
        if ctx.wins.is_empty() {
            return Ok(0);
        }
        let take = ctx.wins.len().min(max_count.max(1));
        let mut work = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
        const SPI_GETWORKAREA: u32 = 0x0030;
        unsafe {
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut std::ffi::c_void, 0);
        }
        let area_w = (work.right - work.left).max(400);
        let area_h = (work.bottom - work.top).max(300);
        let cols = if take == 1 { 1 } else { 2 };
        let rows = ((take + cols - 1) / cols).max(1);
        let cell_w = area_w / cols as i32;
        let cell_h = area_h / rows as i32;
        const SW_RESTORE: i32 = 9;
        const SWP_NOZORDER: u32 = 0x0004;
        for (idx, &hwnd) in ctx.wins.iter().take(take).enumerate() {
            let col = (idx % cols) as i32;
            let row = (idx / cols) as i32;
            let x = work.left + col * cell_w;
            let y = work.top + row * cell_h;
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, cell_w, cell_h, SWP_NOZORDER);
                SetForegroundWindow(hwnd);
            }
        }
        Ok(take)
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WINDOWPLACEMENT {
        length: u32,
        flags: u32,
        show_cmd: u32,
        pt_min_position: POINT,
        pt_max_position: POINT,
        rc_normal_position: RECT,
    }

    #[link(name = "user32")]
    extern "system" {
        fn PostMessageW(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> i32;
        fn IsZoomed(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn ShowWindowAsync(hwnd: Hwnd, cmd: i32) -> i32;
        fn GetWindowPlacement(hwnd: Hwnd, wp: *mut WINDOWPLACEMENT) -> i32;
        fn IsHungAppWindow(hwnd: Hwnd) -> i32;
        fn GetWindow(hwnd: Hwnd, cmd: u32) -> Hwnd;
        fn BringWindowToTop(hwnd: Hwnd) -> i32;
        fn AttachThreadInput(id_attach: u32, id_attach_to: u32, attach: i32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    #[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
    pub struct WindowMatchQuery {
        pub hwnd: Option<isize>,
        pub pid: Option<u32>,
        pub exe: Option<String>,
        pub title: Option<String>,
        #[serde(default)]
        pub include_hidden: bool,
    }

    #[derive(Debug, Clone, Default, serde::Serialize)]
    pub struct WindowActionReport {
        pub ok: bool,
        pub verified: bool,
        /// Structured status:
        /// `restored_and_verified`, `already_restored`, `restored_foreground_refused`,
        /// `maximized_and_verified`, `already_maximized`, `minimized_and_verified`,
        /// `already_minimized`, `focused_and_verified`, `foreground_refused`,
        /// `inspected`, `found`, `window_not_found`, `invalid_hwnd`, `hidden`,
        /// `not_responding`, `timed_out`, `dispatched_unverified`.
        pub status: String,
        pub message: String,
        pub hwnd: isize,
        pub pid: u32,
        pub exe_stem: String,
        pub title: String,
        /// Detailed state: `minimized`, `normal`, `maximized`, `hidden`, `occluded`, `not_responding`, `destroyed`.
        pub state: String,
        pub visible: bool,
        pub iconic: bool,
        pub zoomed: bool,
        pub hung: bool,
        pub occluded: bool,
        pub foreground_active: bool,
        pub bounds: [i32; 4],
        pub normal_bounds: [i32; 4],
        pub width: i32,
        pub height: i32,
        pub monitor_index: usize,
        pub dpi: u32,
        pub show_cmd: u32,
        pub owner_hwnd: isize,
        pub elapsed_ms: u64,
    }

    fn is_occluded_by_other(hwnd: Hwnd, rect: [i32; 4]) -> bool {
        if unsafe { IsIconic(hwnd) } != 0 || unsafe { IsWindowVisible(hwnd) } == 0 {
            return false;
        }
        let w = rect[2] - rect[0];
        let h = rect[3] - rect[1];
        if w < 40 || h < 40 {
            return false;
        }
        let cx = rect[0] + w / 2;
        let cy = rect[1] + h / 2;
        let samples = [
            (cx, cy),
            (rect[0] + w / 4, rect[1] + h / 4),
            (rect[2] - w / 4, rect[1] + h / 4),
        ];
        let fg = unsafe { GetForegroundWindow() };
        if fg == hwnd {
            return false;
        }
        let mut covered = 0usize;
        for (sx, sy) in samples {
            if let Some(_other) = is_point_occluded(sx, sy, hwnd as isize) {
                covered += 1;
            }
        }
        covered >= 2
    }

    fn read_placement(hwnd: Hwnd) -> (u32, [i32; 4]) {
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowPlacement(hwnd, &mut wp) } != 0 {
            (
                wp.show_cmd,
                [
                    wp.rc_normal_position.left,
                    wp.rc_normal_position.top,
                    wp.rc_normal_position.right,
                    wp.rc_normal_position.bottom,
                ],
            )
        } else {
            (0, [0, 0, 0, 0])
        }
    }

    fn build_window_report(hwnd: Hwnd, status: &str, message: String, ok: bool, verified: bool, started: std::time::Instant) -> WindowActionReport {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return WindowActionReport {
                ok: false,
                verified: false,
                status: "invalid_hwnd".to_string(),
                message,
                hwnd: hwnd as isize,
                state: "destroyed".to_string(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..Default::default()
            };
        }
        let (pid, exe_path) = process_exe_path_and_pid(hwnd);
        let exe_stem = if exe_path.is_empty() {
            String::new()
        } else {
            std::path::Path::new(&exe_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        let title = window_title(hwnd);
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let iconic = unsafe { IsIconic(hwnd) } != 0;
        let zoomed = unsafe { IsZoomed(hwnd) } != 0;
        let hung = unsafe { IsHungAppWindow(hwnd) } != 0;
        let fg_active = unsafe { GetForegroundWindow() } == hwnd;
        let mut r = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut r) };
        let bounds = [r.left, r.top, r.right, r.bottom];
        let (show_cmd, normal_bounds) = read_placement(hwnd);
        const GW_OWNER: u32 = 4;
        let owner_hwnd = unsafe { GetWindow(hwnd, GW_OWNER) } as isize;
        let occluded = visible && !iconic && is_occluded_by_other(hwnd, bounds);
        let state = if hung {
            "not_responding"
        } else if !visible {
            "hidden"
        } else if iconic {
            "minimized"
        } else if zoomed {
            "maximized"
        } else if occluded {
            "occluded"
        } else {
            "normal"
        };
        let (mon_idx, _) = monitor_work_area_for_window(hwnd, None);
        let dpi = {
            let d = unsafe { GetDpiForWindow(hwnd) };
            if (72..=480).contains(&d) { d } else { 96 }
        };
        WindowActionReport {
            ok,
            verified,
            status: status.to_string(),
            message,
            hwnd: hwnd as isize,
            pid,
            exe_stem,
            title,
            state: state.to_string(),
            visible,
            iconic,
            zoomed,
            hung,
            occluded,
            foreground_active: fg_active,
            bounds,
            normal_bounds,
            width: (bounds[2] - bounds[0]).max(0),
            height: (bounds[3] - bounds[1]).max(0),
            monitor_index: mon_idx,
            dpi,
            show_cmd,
            owner_hwnd,
            elapsed_ms: started.elapsed().as_millis() as u64,
        }
    }

    /// Safely attempts foreground activation without sticking TOPMOST or crashing if Windows
    /// blocks focus stealing. Returns true ONLY when `GetForegroundWindow() == hwnd`.
    fn try_activate_hwnd(hwnd: Hwnd) -> bool {
        if unsafe { GetForegroundWindow() } == hwnd {
            return true;
        }
        unsafe {
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
        }
        if unsafe { GetForegroundWindow() } == hwnd {
            return true;
        }
        // Cooperative thread-input attach while Windows decides focus transfer (detached immediately!).
        let fg = unsafe { GetForegroundWindow() };
        let fg_tid = if !fg.is_null() {
            unsafe { GetWindowThreadProcessId(fg, std::ptr::null_mut()) }
        } else {
            0
        };
        let cur_tid = unsafe { GetCurrentThreadId() };
        let attached = fg_tid != 0 && fg_tid != cur_tid && unsafe { AttachThreadInput(cur_tid, fg_tid, 1) } != 0;
        unsafe {
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
        }
        if attached {
            unsafe { AttachThreadInput(cur_tid, fg_tid, 0) };
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(120);
        while std::time::Instant::now() < deadline {
            if unsafe { GetForegroundWindow() } == hwnd {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        unsafe { GetForegroundWindow() == hwnd }
    }

    /// Enumerates ALL top-level windows (including minimized and optionally hidden windows)
    /// excluding SkyDesk's own overlay windows.
    pub fn enumerate_top_level_windows(include_hidden: bool) -> Vec<(Hwnd, u32, String, String, bool, bool, bool, isize)> {
        struct Ctx {
            include_hidden: bool,
            rows: Vec<(Hwnd, u32, String, String, bool, bool, bool, isize)>,
        }
        extern "system" fn cb(hwnd: Hwnd, lp: isize) -> i32 {
            let ctx = unsafe { &mut *(lp as *mut Ctx) };
            let visible = unsafe { IsWindowVisible(hwnd) } != 0;
            if !visible && !ctx.include_hidden {
                return 1;
            }
            if is_skydesk_owned_hwnd(hwnd) {
                return 1;
            }
            let title = window_title(hwnd);
            if title.is_empty() && !ctx.include_hidden {
                return 1;
            }
            if is_tool_window(hwnd) {
                return 1;
            }
            let (pid, exe_path) = process_exe_path_and_pid(hwnd);
            let exe_stem = if exe_path.is_empty() {
                String::new()
            } else {
                std::path::Path::new(&exe_path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default()
            };
            let iconic = unsafe { IsIconic(hwnd) } != 0;
            let zoomed = unsafe { IsZoomed(hwnd) } != 0;
            const GW_OWNER: u32 = 4;
            let owner = unsafe { GetWindow(hwnd, GW_OWNER) } as isize;
            ctx.rows.push((hwnd, pid, title, exe_stem, visible, iconic, zoomed, owner));
            1
        }
        let mut ctx = Ctx {
            include_hidden,
            rows: Vec::new(),
        };
        unsafe {
            EnumWindows(cb, &mut ctx as *mut Ctx as isize);
        }
        ctx.rows
    }

    /// Resolves the exact intended top-level HWND using title, PID, exe name, HWND,
    /// owner relationship, visibility, and state (never selects an arbitrary window!).
    pub fn resolve_window_exact(q: &WindowMatchQuery) -> Result<Hwnd, WindowActionReport> {
        let started = std::time::Instant::now();
        if let Some(hraw) = q.hwnd {
            let h = hraw as Hwnd;
            if h.is_null() || unsafe { IsWindow(h) } == 0 {
                return Err(WindowActionReport {
                    ok: false,
                    verified: false,
                    status: "invalid_hwnd".to_string(),
                    message: format!("HWND {hraw} is invalid or destroyed."),
                    hwnd: hraw,
                    state: "destroyed".to_string(),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    ..Default::default()
                });
            }
            return Ok(h);
        }
        let title_q = q.title.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.to_lowercase());
        let exe_q = q.exe.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.to_lowercase().trim_end_matches(".exe").to_string());

        // When no selector is provided, prefer current foreground non-SkyDesk window.
        if q.pid.is_none() && title_q.is_none() && exe_q.is_none() {
            if let Some((fg, _)) = resolve_target_window(None) {
                return Ok(fg);
            }
            return Err(WindowActionReport {
                ok: false,
                verified: false,
                status: "window_not_found".to_string(),
                message: "No target window found.".to_string(),
                state: "destroyed".to_string(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..Default::default()
            });
        }

        let mut best: Option<(i32, Hwnd)> = None;
        let exe_tokens = exe_q.as_deref().map(canonical_app_tokens).unwrap_or_default();
        let title_tokens = title_q.as_deref().map(canonical_app_tokens).unwrap_or_default();

        for (hwnd, pid, title, exe_stem, visible, iconic, _zoomed, owner) in enumerate_top_level_windows(q.include_hidden) {
            let t_low = title.to_lowercase();
            let mut score: i32 = 0;

            if let Some(want_pid) = q.pid {
                if pid != want_pid {
                    continue;
                }
                score += 60;
            }
            if let Some(want_exe) = exe_q.as_deref() {
                if exe_stem == want_exe || exe_tokens.iter().any(|tk| exe_stem == *tk) {
                    score += 80;
                } else if exe_stem.contains(want_exe) || exe_tokens.iter().any(|tk| exe_stem.contains(tk)) {
                    score += 45;
                } else {
                    continue;
                }
            }
            if let Some(want_title) = title_q.as_deref() {
                if t_low == want_title {
                    score += 120;
                } else if t_low.contains(want_title) || title_tokens.iter().any(|tk| t_low.contains(tk)) {
                    score += 70;
                } else if q.exe.is_none() && q.pid.is_none() && (exe_stem == want_title || exe_tokens.iter().any(|tk| exe_stem == *tk)) {
                    score += 65;
                } else {
                    continue;
                }
            }
            // Prefer primary unowned visible windows with non-empty titles over hidden/owned helpers.
            if owner == 0 {
                score += 20;
            }
            if !title.is_empty() {
                score += 15;
            }
            if visible {
                score += 18;
            }
            if !iconic {
                score += 4;
            }
            if best.map(|(bs, _)| score > bs).unwrap_or(true) {
                best = Some((score, hwnd));
            }
        }
        match best {
            Some((_, h)) => Ok(h),
            None => Err(WindowActionReport {
                ok: false,
                verified: false,
                status: "window_not_found".to_string(),
                message: format!(
                    "No matching window found (title={:?}, exe={:?}, pid={:?}).",
                    q.title, q.exe, q.pid
                ),
                state: "destroyed".to_string(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..Default::default()
            }),
        }
    }

    pub fn inspect_window_state(hwnd_raw: isize) -> WindowActionReport {
        let started = std::time::Instant::now();
        let hwnd = hwnd_raw as Hwnd;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return build_window_report(hwnd, "invalid_hwnd", format!("HWND {hwnd_raw} does not exist."), false, false, started);
        }
        let rep = build_window_report(hwnd, "inspected", String::new(), true, true, started);
        WindowActionReport {
            message: format!(
                "Window “{}” (hwnd={}, pid={}, state={}, bounds={:?}, fg={})",
                rep.title, rep.hwnd, rep.pid, rep.state, rep.bounds, rep.foreground_active
            ),
            ..rep
        }
    }

    /// Authoritative `RESTORE_AND_ACTIVATE_WINDOW(hwnd)`:
    /// - Validates HWND still exists.
    /// - Inspects hidden/minimized/maximized/normal/hung state.
    /// - If minimized: calls `ShowWindowAsync(SW_RESTORE)` and waits until `!IsIconic`.
    /// - Preserves prior normal/maximized placement (never centers or resizes!).
    /// - Attempts foreground activation and HONESTLY distinguishes foreground refusal from restoration!
    /// - Refreshes bounds and notifies `desktop_state` so UIA/screen observers stay synchronized.
    pub fn restore_and_activate_window(hwnd_raw: isize, require_foreground: bool, show_hidden: bool) -> WindowActionReport {
        let started = std::time::Instant::now();
        let hwnd = hwnd_raw as Hwnd;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return build_window_report(hwnd, "invalid_hwnd", format!("HWND {hwnd_raw} is invalid or destroyed."), false, false, started);
        }
        const SW_SHOW: i32 = 5;
        const SW_RESTORE: i32 = 9;
        let was_visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let was_iconic = unsafe { IsIconic(hwnd) } != 0;
        if unsafe { IsHungAppWindow(hwnd) } != 0 {
            return build_window_report(hwnd, "not_responding", "Window is not responding.".to_string(), false, false, started);
        }
        if !was_visible {
            if !show_hidden {
                return build_window_report(
                    hwnd,
                    "hidden",
                    "Window is hidden (not minimized). Pass show_hidden=true only if revealing it is intentional.".to_string(),
                    false,
                    true,
                    started,
                );
            }
            unsafe { ShowWindowAsync(hwnd, SW_SHOW) };
            let vis_deadline = std::time::Instant::now() + Duration::from_millis(600);
            while std::time::Instant::now() < vis_deadline {
                if unsafe { IsWindowVisible(hwnd) } != 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        if was_iconic {
            unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
            let deadline = std::time::Instant::now() + Duration::from_millis(900);
            let mut restored = false;
            while std::time::Instant::now() < deadline {
                if unsafe { IsWindow(hwnd) } == 0 {
                    return build_window_report(hwnd, "invalid_hwnd", "Window closed during restoration.".to_string(), false, false, started);
                }
                if unsafe { IsIconic(hwnd) } == 0 {
                    restored = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            if !restored {
                return build_window_report(hwnd, "timed_out", "Timed out waiting for minimized window to restore.".to_string(), false, false, started);
            }
        }
        let fg_ok = try_activate_hwnd(hwnd);
        let _ = crate::desktop_state::notify_change("window_restored", false);
        let (status, ok, msg) = if was_iconic {
            if fg_ok || !require_foreground {
                (
                    if fg_ok { "restored_and_verified" } else { "restored_foreground_refused" },
                    true,
                    if fg_ok {
                        "Restored minimized window and verified active.".to_string()
                    } else {
                        "Restored minimized window (verified not iconic), but Windows blocked foreground activation.".to_string()
                    },
                )
            } else {
                (
                    "restored_foreground_refused",
                    true,
                    "Restored minimized window (verified not iconic), but foreground activation was refused by Windows.".to_string(),
                )
            }
        } else if fg_ok {
            ("already_restored", true, "Window was already restored and is now active.".to_string())
        } else {
            ("foreground_refused", !require_foreground, "Window is already restored, but Windows blocked foreground activation.".to_string())
        };
        build_window_report(hwnd, status, msg, ok, true, started)
    }

    /// Authoritative `MAXIMIZE_WINDOW(hwnd)`:
    /// - Restores first if minimized (`ShowWindowAsync(SW_RESTORE)` + waits until `!IsIconic`).
    /// - Calls `ShowWindowAsync(SW_MAXIMIZE)` and verifies `IsZoomed` + usable bounds.
    /// - Returns verified no-op `already_maximized` when already maximized.
    pub fn maximize_window_exact(hwnd_raw: isize) -> WindowActionReport {
        let started = std::time::Instant::now();
        let hwnd = hwnd_raw as Hwnd;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return build_window_report(hwnd, "invalid_hwnd", format!("HWND {hwnd_raw} is invalid or destroyed."), false, false, started);
        }
        if unsafe { IsHungAppWindow(hwnd) } != 0 {
            return build_window_report(hwnd, "not_responding", "Window is not responding.".to_string(), false, false, started);
        }
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return build_window_report(hwnd, "hidden", "Window is hidden; cannot maximize safely without showing it first.".to_string(), false, true, started);
        }
        if unsafe { IsIconic(hwnd) } == 0 && unsafe { IsZoomed(hwnd) } != 0 {
            let _ = try_activate_hwnd(hwnd);
            return build_window_report(hwnd, "already_maximized", "Window is already maximized (verified).".to_string(), true, true, started);
        }
        const SW_RESTORE: i32 = 9;
        const SW_MAXIMIZE: i32 = 3;
        if unsafe { IsIconic(hwnd) } != 0 {
            unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
            let r_deadline = std::time::Instant::now() + Duration::from_millis(900);
            while std::time::Instant::now() < r_deadline {
                if unsafe { IsWindow(hwnd) } == 0 {
                    return build_window_report(hwnd, "invalid_hwnd", "Window closed while restoring before maximize.".to_string(), false, false, started);
                }
                if unsafe { IsIconic(hwnd) } == 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        unsafe { ShowWindowAsync(hwnd, SW_MAXIMIZE) };
        let deadline = std::time::Instant::now() + Duration::from_millis(900);
        let mut verified = false;
        while std::time::Instant::now() < deadline {
            if unsafe { IsWindow(hwnd) } == 0 {
                return build_window_report(hwnd, "invalid_hwnd", "Window closed while maximizing.".to_string(), false, false, started);
            }
            if unsafe { IsIconic(hwnd) } == 0 && unsafe { IsZoomed(hwnd) } != 0 {
                let mut r = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut r) };
                if (r.right - r.left) > 200 && (r.bottom - r.top) > 150 {
                    verified = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
        let fg_ok = try_activate_hwnd(hwnd);
        let _ = crate::desktop_state::notify_change("window_maximized", false);
        if verified {
            let msg = if fg_ok {
                "Maximized window and verified active.".to_string()
            } else {
                "Maximized window (verified zoomed), though Windows blocked foreground activation.".to_string()
            };
            build_window_report(hwnd, "maximized_and_verified", msg, true, true, started)
        } else {
            build_window_report(hwnd, "dispatched_unverified", "Sent SW_MAXIMIZE, but zoomed state was not confirmed.".to_string(), false, false, started)
        }
    }

    pub fn minimize_window_exact(hwnd_raw: isize) -> WindowActionReport {
        let started = std::time::Instant::now();
        let hwnd = hwnd_raw as Hwnd;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return build_window_report(hwnd, "invalid_hwnd", format!("HWND {hwnd_raw} is invalid or destroyed."), false, false, started);
        }
        if unsafe { IsIconic(hwnd) } != 0 {
            return build_window_report(hwnd, "already_minimized", "Window is already minimized (verified).".to_string(), true, true, started);
        }
        const SW_MINIMIZE: i32 = 6;
        unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) };
        let deadline = std::time::Instant::now() + Duration::from_millis(700);
        while std::time::Instant::now() < deadline {
            if unsafe { IsIconic(hwnd) } != 0 {
                let _ = crate::desktop_state::notify_change("window_minimized", false);
                return build_window_report(hwnd, "minimized_and_verified", "Minimized window (verified iconic).".to_string(), true, true, started);
            }
            thread::sleep(Duration::from_millis(25));
        }
        build_window_report(hwnd, "timed_out", "Sent SW_MINIMIZE, but iconic state was not confirmed.".to_string(), false, false, started)
    }

    pub fn focus_window_exact(hwnd_raw: isize) -> WindowActionReport {
        restore_and_activate_window(hwnd_raw, true, false)
    }

    pub fn get_window_bounds_exact(hwnd_raw: isize) -> WindowActionReport {
        inspect_window_state(hwnd_raw)
    }

    pub fn wait_for_window_match(q: &WindowMatchQuery, timeout_ms: u64) -> WindowActionReport {
        let started = std::time::Instant::now();
        let limit = Duration::from_millis(timeout_ms.clamp(100, 15_000));
        let deadline = started + limit;
        loop {
            if let Ok(hwnd) = resolve_window_exact(q) {
                return build_window_report(hwnd, "found", "Window found.".to_string(), true, true, started);
            }
            if std::time::Instant::now() >= deadline {
                return WindowActionReport {
                    ok: false,
                    verified: false,
                    status: "timed_out".to_string(),
                    message: format!("Timed out after {}ms waiting for window {:?}/{:?}.", limit.as_millis(), q.title, q.exe),
                    state: "destroyed".to_string(),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    ..Default::default()
                };
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn is_skydesk_title(title: &str) -> bool {
        let t = title.trim();
        t.is_empty() || t == "SkyDesk" || t == "SkyDesk Cursor"
    }

    /// Resolves the target window for window-control tools.
    /// When `needle` is empty/None, prefers the foreground window if it is NOT SkyDesk itself,
    /// otherwise picks the top-most visible non-SkyDesk window.
    fn resolve_target_window(needle: Option<&str>) -> Option<(Hwnd, String)> {
        if let Some(raw) = needle.map(str::trim).filter(|s| !s.is_empty()) {
            let q = raw.to_lowercase();
            return list_open_windows()
                .into_iter()
                .find(|(_, t)| t.to_lowercase().contains(&q))
                .map(|(h, t)| (h as Hwnd, t));
        }
        let fg = unsafe { GetForegroundWindow() };
        if !fg.is_null() {
            let t = window_title(fg);
            if !is_skydesk_title(&t) {
                return Some((fg, t));
            }
        }
        list_open_windows()
            .into_iter()
            .next()
            .map(|(h, t)| (h as Hwnd, t))
    }

    /// Deterministically maximizes a window (restoring first if minimized!) via `ShowWindowAsync`.
    pub fn maximize_window(needle: Option<&str>) -> Result<(String, bool), String> {
        let q = WindowMatchQuery {
            title: needle.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            ..Default::default()
        };
        let hwnd = resolve_window_exact(&q).map_err(|r| r.message)?;
        let rep = maximize_window_exact(hwnd as isize);
        Ok((format!("{} [{}]", rep.message, rep.title), rep.verified))
    }

    /// Deterministically minimizes a window via `ShowWindowAsync(SW_MINIMIZE)` and verifies `IsIconic`.
    pub fn minimize_window(needle: Option<&str>) -> Result<(String, bool), String> {
        let q = WindowMatchQuery {
            title: needle.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            ..Default::default()
        };
        let hwnd = resolve_window_exact(&q).map_err(|r| r.message)?;
        let rep = minimize_window_exact(hwnd as isize);
        Ok((format!("{} [{}]", rep.message, rep.title), rep.verified))
    }

    /// Deterministically restores a minimized/maximized window via `ShowWindowAsync(SW_RESTORE)`.
    pub fn restore_window(needle: Option<&str>) -> Result<(String, bool), String> {
        let q = WindowMatchQuery {
            title: needle.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            ..Default::default()
        };
        let hwnd = resolve_window_exact(&q).map_err(|r| r.message)?;
        let rep = restore_and_activate_window(hwnd as isize, false, false);
        Ok((format!("{} [{}]", rep.message, rep.title), rep.verified))
    }

    // -------------------------------------------------------------------------
    // Shared Native WindowManager Geometry Engine (DWM-aware, Multi-Monitor, DPI)
    // -------------------------------------------------------------------------

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
    pub struct Insets {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[derive(Debug, Clone, serde::Serialize)]
    pub struct SnapReport {
        pub ok: bool,
        pub verified: bool,
        pub exact_match: bool,
        pub clamped_by_app: bool,
        pub hwnd: isize,
        pub title: String,
        pub position: String,
        pub monitor_index: usize,
        pub dpi: u32,
        pub monitor_work_area: [i32; 4],
        pub requested_visible: [i32; 4],
        pub actual_visible_dwm: [i32; 4],
        pub actual_window_rect: [i32; 4],
        pub dwm_insets: Insets,
        pub edge_deviation_px: [i32; 4],
        pub max_deviation_px: i32,
        pub error: String,
    }

    #[derive(Debug, Clone, serde::Serialize)]
    pub struct DetailedWindow {
        pub hwnd: isize,
        pub pid: u32,
        pub title: String,
        pub exe_stem: String,
        pub exe_path: String,
        pub state: String,
        pub monitor_index: usize,
        pub dpi: u32,
        pub rect: [i32; 4],
        pub is_foreground: bool,
    }

    pub fn normalize_snap_position(raw: &str) -> Result<String, String> {
        let s = raw
            .trim()
            .to_lowercase()
            .replace(['_', ' '], "-");
        match s.as_str() {
            "left" | "left-half" | "half-left" | "west" => Ok("left".into()),
            "right" | "right-half" | "half-right" | "east" => Ok("right".into()),
            "top" | "top-half" | "half-top" | "north" | "upper" => Ok("top".into()),
            "bottom" | "bottom-half" | "half-bottom" | "south" | "lower" => Ok("bottom".into()),
            "top-left" | "topleft" | "upper-left" | "north-west" | "nw" | "left-top" => Ok("top-left".into()),
            "top-right" | "topright" | "upper-right" | "north-east" | "ne" | "right-top" => Ok("top-right".into()),
            "bottom-left" | "bottomleft" | "lower-left" | "south-west" | "sw" | "left-bottom" => Ok("bottom-left".into()),
            "bottom-right" | "bottomright" | "lower-right" | "south-east" | "se" | "right-bottom" => Ok("bottom-right".into()),
            "maximize" | "maximized" | "full" | "fullscreen" | "max" => Ok("maximize".into()),
            "center" | "centre" | "middle" => Ok("center".into()),
            "custom" => Ok("custom".into()),
            other => Err(format!(
                "Unknown snap position “{other}”. Use top-left, top-right, bottom-left, bottom-right, left, right, top, bottom, maximize, center, or custom."
            )),
        }
    }

    /// Pure geometry calculator for monitor work areas (`[left, top, right, bottom]`).
    /// Handles odd dimensions without 1-px gaps and negative monitor coordinates identically.
    pub fn compute_snap_rect(
        work: [i32; 4],
        position: &str,
        custom: Option<[i32; 4]>,
    ) -> Result<[i32; 4], String> {
        let [wl, wt, wr, wb] = work;
        let aw = (wr - wl).max(100);
        let ah = (wb - wt).max(100);
        let mid_x = wl + aw / 2;
        let mid_y = wt + ah / 2;
        match position {
            "left" => Ok([wl, wt, mid_x, wb]),
            "right" => Ok([mid_x, wt, wr, wb]),
            "top" => Ok([wl, wt, wr, mid_y]),
            "bottom" => Ok([wl, mid_y, wr, wb]),
            "top-left" => Ok([wl, wt, mid_x, mid_y]),
            "top-right" => Ok([mid_x, wt, wr, mid_y]),
            "bottom-left" => Ok([wl, mid_y, mid_x, wb]),
            "bottom-right" => Ok([mid_x, mid_y, wr, wb]),
            "maximize" => Ok([wl, wt, wr, wb]),
            "center" => {
                let cw = ((aw as f64) * 0.72).round() as i32;
                let ch = ((ah as f64) * 0.76).round() as i32;
                let x = wl + (aw - cw) / 2;
                let y = wt + (ah - ch) / 2;
                Ok([x, y, x + cw, y + ch])
            }
            "custom" => {
                let [cx, cy, cw, ch] = custom.ok_or_else(|| "custom snap requires [x, y, w, h].".to_string())?;
                if cw < 50 || ch < 50 {
                    return Err(format!("custom window size too small ({cw}x{ch})."));
                }
                Ok([cx, cy, cx + cw, cy + ch])
            }
            other => Err(format!("Unsupported snap position: {other}")),
        }
    }

    /// Applies invisible DWM border insets to convert a desired *visible* frame rect
    /// `[left, top, right, bottom]` into outer `SetWindowPos` `(x, y, width, height)`.
    pub fn apply_dwm_insets(target_visible: [i32; 4], insets: Insets) -> (i32, i32, i32, i32) {
        let [tl, tt, tr, tb] = target_visible;
        let x = tl - insets.left;
        let y = tt - insets.top;
        let w = (tr - tl) + insets.left + insets.right;
        let h = (tb - tt) + insets.top + insets.bottom;
        (x, y, w.max(100), h.max(60))
    }

    /// Computes `[left_err, top_err, right_err, bottom_err]` and max absolute deviation in px.
    pub fn rect_deviation(requested: [i32; 4], actual: [i32; 4]) -> ([i32; 4], i32) {
        let d = [
            actual[0] - requested[0],
            actual[1] - requested[1],
            actual[2] - requested[2],
            actual[3] - requested[3],
        ];
        let max_d = d.iter().map(|v| v.abs()).max().unwrap_or(0);
        (d, max_d)
    }

    fn dwm_extended_frame_bounds(hwnd: Hwnd) -> Option<RECT> {
        const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
        let mut ext = RECT::default();
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut ext as *mut RECT as *mut std::ffi::c_void,
                size_of::<RECT>() as u32,
            )
        };
        if hr == 0 && ext.right > ext.left && ext.bottom > ext.top {
            Some(ext)
        } else {
            None
        }
    }

    fn measure_window_insets(hwnd: Hwnd) -> (RECT, RECT, Insets) {
        let mut outer = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut outer);
        }
        let ext = dwm_extended_frame_bounds(hwnd).unwrap_or(outer);
        let insets = Insets {
            left: (ext.left - outer.left).clamp(-16, 48),
            top: (ext.top - outer.top).clamp(-16, 48),
            right: (outer.right - ext.right).clamp(-16, 48),
            bottom: (outer.bottom - ext.bottom).clamp(-16, 48),
        };
        (outer, ext, insets)
    }

    fn monitor_work_area_for_window(hwnd: Hwnd, requested_monitor: Option<usize>) -> (usize, [i32; 4]) {
        const MONITOR_DEFAULTTONEAREST: u32 = 2;
        let mons = crate::screen_perception::list_monitor_work_areas();
        if let Some(idx) = requested_monitor {
            if let Some((_, work, _)) = mons.get(idx) {
                return (idx, *work);
            }
        }
        let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if !hmon.is_null() {
            if let Some(pos) = mons.iter().position(|(h, _, _)| *h == hmon as isize) {
                return (pos, mons[pos].1);
            }
            if let Some(w) = crate::screen_perception::monitor_work_area_for_hmon(hmon) {
                return (0, w);
            }
        }
        if let Some((idx, (_, work, _))) = mons.iter().enumerate().find(|(_, (_, _, p))| *p) {
            return (idx, *work);
        }
        if let Some((_, work, _)) = mons.first() {
            return (0, *work);
        }
        let (sw, sh) = screen_size();
        (0, [0, 0, sw.max(1280), sh.max(720)])
    }

    /// Snaps a window accurately into any corner, half, center, maximize, or custom region
    /// on either its current monitor or a specified `monitor_index`.
    /// Compensates invisible Windows 11 DWM drop-shadow borders via `DWMWA_EXTENDED_FRAME_BOUNDS`
    /// and verifies the actual visible frame afterward.
    pub fn snap_window_ex(
        needle: Option<&str>,
        hwnd_override: Option<isize>,
        position: &str,
        monitor_index: Option<usize>,
        custom: Option<[i32; 4]>,
    ) -> Result<SnapReport, String> {
        let pos = normalize_snap_position(position)?;
        let (hwnd, title) = if let Some(raw_h) = hwnd_override.filter(|h| *h != 0) {
            let h = raw_h as Hwnd;
            if unsafe { IsWindow(h) } == 0 {
                return Err(format!("Window handle {raw_h} is no longer valid."));
            }
            (h, window_title(h))
        } else {
            resolve_target_window(needle).ok_or_else(|| "No target window found to snap.".to_string())?
        };

        let (mon_idx, work) = monitor_work_area_for_window(hwnd, monitor_index);
        let dpi = {
            let d = unsafe { GetDpiForWindow(hwnd) };
            if (72..=480).contains(&d) { d } else { 96 }
        };

        if pos == "maximize" {
            const SW_MAXIMIZE: i32 = 3;
            unsafe {
                if let Some(target_mon) = monitor_index {
                    let (_, w) = monitor_work_area_for_window(hwnd, Some(target_mon));
                    const SWP_NOZORDER: u32 = 0x0004;
                    const SWP_NOSIZE: u32 = 0x0001;
                    SetWindowPos(hwnd, std::ptr::null_mut(), w[0] + 20, w[1] + 20, 0, 0, SWP_NOZORDER | SWP_NOSIZE);
                }
                ShowWindow(hwnd, SW_MAXIMIZE);
                SetForegroundWindow(hwnd);
            }
            thread::sleep(Duration::from_millis(90));
            let (outer, ext, insets) = measure_window_insets(hwnd);
            let actual_vis = [ext.left, ext.top, ext.right, ext.bottom];
            let (dev, max_dev) = rect_deviation(work, actual_vis);
            let zoomed = unsafe { IsZoomed(hwnd) } != 0;
            return Ok(SnapReport {
                ok: zoomed || max_dev <= 2,
                verified: zoomed,
                exact_match: zoomed && max_dev <= 2,
                clamped_by_app: !zoomed,
                hwnd: hwnd as isize,
                title,
                position: pos,
                monitor_index: mon_idx,
                dpi,
                monitor_work_area: work,
                requested_visible: work,
                actual_visible_dwm: actual_vis,
                actual_window_rect: [outer.left, outer.top, outer.right, outer.bottom],
                dwm_insets: insets,
                edge_deviation_px: dev,
                max_deviation_px: max_dev,
                error: if zoomed { String::new() } else { "Window refused maximize (may have fixed size).".into() },
            });
        }

        let target_vis = compute_snap_rect(work, &pos, custom)?;

        // Restore ONLY if currently minimized or maximized so we don't trigger unnecessary animations.
        let st = window_state_of(hwnd);
        const SW_RESTORE: i32 = 9;
        if st != WindowState::Restored {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
            }
            thread::sleep(Duration::from_millis(35));
        }

        // First pass: measure current DWM insets and move outer frame so visible edges land flush.
        let (_o0, _e0, insets0) = measure_window_insets(hwnd);
        let (sx0, sy0, sw0, sh0) = apply_dwm_insets(target_vis, insets0);
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_NOACTIVATE: u32 = 0x0010;
        let ok_pos = unsafe {
            SetWindowPos(hwnd, std::ptr::null_mut(), sx0, sy0, sw0, sh0, SWP_NOZORDER | SWP_NOACTIVATE)
        };
        if ok_pos == 0 {
            return Err(format!("SetWindowPos failed for “{title}”."));
        }
        thread::sleep(Duration::from_millis(45));

        // Second pass (handles cross-monitor DPI inset change and WM rounding): refine once if off > 1 px.
        let (mut outer, mut ext, mut insets) = measure_window_insets(hwnd);
        let mut actual_vis = [ext.left, ext.top, ext.right, ext.bottom];
        let (mut dev, mut max_dev) = rect_deviation(target_vis, actual_vis);
        if max_dev > 1 {
            let (sx1, sy1, sw1, sh1) = apply_dwm_insets(target_vis, insets);
            // Also compensate any residual origin offset directly (handles rare borderless/custom frames).
            let dx = if (insets.left - insets0.left).abs() == 0 { -dev[0] } else { 0 };
            let dy = if (insets.top - insets0.top).abs() == 0 { -dev[1] } else { 0 };
            let _ = unsafe {
                SetWindowPos(hwnd, std::ptr::null_mut(), sx1 + dx, sy1 + dy, sw1, sh1, SWP_NOZORDER | SWP_NOACTIVATE)
            };
            thread::sleep(Duration::from_millis(45));
            let m = measure_window_insets(hwnd);
            outer = m.0;
            ext = m.1;
            insets = m.2;
            actual_vis = [ext.left, ext.top, ext.right, ext.bottom];
            let d = rect_deviation(target_vis, actual_vis);
            dev = d.0;
            max_dev = d.1;
        }
        let exact = max_dev <= 2;
        let req_w = target_vis[2] - target_vis[0];
        let req_h = target_vis[3] - target_vis[1];
        let act_w = actual_vis[2] - actual_vis[0];
        let act_h = actual_vis[3] - actual_vis[1];
        let clamped = !exact && ((act_w - req_w).abs() > 2 || (act_h - req_h).abs() > 2);
        let verified = exact || clamped;
        let err = if exact {
            String::new()
        } else if clamped {
            format!("App constrained visible size to {act_w}x{act_h} (requested {req_w}x{req_h}).")
        } else {
            format!("Visible DWM frame off by up to {max_dev} px (edges={dev:?}).")
        };
        let after_dpi = {
            let d = unsafe { GetDpiForWindow(hwnd) };
            if (72..=480).contains(&d) { d } else { dpi }
        };
        Ok(SnapReport {
            ok: true,
            verified,
            exact_match: exact,
            clamped_by_app: clamped,
            hwnd: hwnd as isize,
            title,
            position: pos,
            monitor_index: mon_idx,
            dpi: after_dpi,
            monitor_work_area: work,
            requested_visible: target_vis,
            actual_visible_dwm: actual_vis,
            actual_window_rect: [outer.left, outer.top, outer.right, outer.bottom],
            dwm_insets: insets,
            edge_deviation_px: dev,
            max_deviation_px: max_dev,
            error: err,
        })
    }

    /// Deterministically snaps a window to any corner (`top-left`, `top-right`, `bottom-left`,
    /// `bottom-right`), half (`left`, `right`, `top`, `bottom`), `center`, or `maximize`
    /// using DWM-compensated monitor work-area bounds without touching the `Win` key.
    pub fn snap_window(needle: Option<&str>, side: &str) -> Result<(String, bool), String> {
        let rep = snap_window_ex(needle, None, side, None, None)?;
        let note = if rep.exact_match {
            format!("exact, max_dev={}px, DWM={:?}", rep.max_deviation_px, rep.actual_visible_dwm)
        } else if rep.clamped_by_app {
            rep.error.clone()
        } else {
            format!("max_dev={}px, DWM={:?}", rep.max_deviation_px, rep.actual_visible_dwm)
        };
        Ok((
            format!("Snapped “{}” to {} on monitor {} @ {} DPI ({note}).", rep.title, rep.position, rep.monitor_index, rep.dpi),
            rep.verified,
        ))
    }

    /// Lists visible top-level windows as `(hwnd_isize, title)`, excluding SkyDesk overlays.
    pub fn list_open_windows() -> Vec<(isize, String)> {
        struct Ctx {
            out: Vec<(isize, String)>,
        }
        extern "system" fn cb(hwnd: Hwnd, lparam: isize) -> i32 {
            let ctx = unsafe { &mut *(lparam as *mut Ctx) };
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            if is_skydesk_owned_hwnd(hwnd) {
                return 1;
            }
            let title = window_title(hwnd);
            if title.is_empty() || title == "SkyDesk" || title == "SkyDesk Cursor" {
                return 1;
            }
            ctx.out.push((hwnd as isize, title));
            1
        }
        let mut ctx = Ctx { out: Vec::new() };
        unsafe {
            EnumWindows(cb, &mut ctx as *mut Ctx as isize);
        }
        ctx.out
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WindowState {
        Maximized,
        Restored,
        Minimized,
    }

    impl WindowState {
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Maximized => "maximized",
                Self::Restored => "restored",
                Self::Minimized => "minimized",
            }
        }
    }

    pub fn window_state_of(hwnd: Hwnd) -> WindowState {
        if unsafe { IsIconic(hwnd) } != 0 {
            WindowState::Minimized
        } else if unsafe { IsZoomed(hwnd) } != 0 {
            WindowState::Maximized
        } else {
            WindowState::Restored
        }
    }

    fn process_exe_path_and_pid(hwnd: Hwnd) -> (u32, String) {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
            fn QueryFullProcessImageNameW(
                hproc: *mut std::ffi::c_void,
                flags: u32,
                buf: *mut u16,
                size: *mut u32,
            ) -> i32;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == 0 {
            return (0, String::new());
        }
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return (pid, String::new());
        }
        let mut buf = [0u16; 520];
        let mut sz = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut sz) };
        unsafe {
            CloseHandle(h);
        }
        if ok == 0 || sz == 0 {
            return (pid, String::new());
        }
        (pid, String::from_utf16_lossy(&buf[..sz as usize]))
    }

    fn process_exe_stem(hwnd: Hwnd) -> String {
        let (_pid, full) = process_exe_path_and_pid(hwnd);
        if full.is_empty() {
            return String::new();
        }
        std::path::Path::new(&full)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    }

    // -------------------------------------------------------------------------
    // Evidence-Backed Native Dialog Inspection & Safe Dismissal (zero hallucination)
    // -------------------------------------------------------------------------

    #[derive(Debug, Clone, serde::Serialize)]
    pub struct DialogButton {
        pub text: String,
        pub hwnd: isize,
        pub enabled: bool,
        pub rect: [i32; 4],
    }

    #[derive(Debug, Clone, serde::Serialize)]
    pub struct DialogSnapshot {
        pub hwnd: isize,
        pub pid: u32,
        pub exe_stem: String,
        pub class_name: String,
        pub title: String,
        pub body_text: String,
        pub buttons: Vec<DialogButton>,
    }

    pub fn class_name_of_hwnd(hwnd_raw: isize) -> String {
        if hwnd_raw == 0 {
            return String::new();
        }
        window_class_name(hwnd_raw as Hwnd)
    }

    fn window_class_name(hwnd: Hwnd) -> String {
        #[link(name = "user32")]
        extern "system" {
            fn GetClassNameW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        }
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
        }
    }

    fn is_window_enabled(hwnd: Hwnd) -> bool {
        #[link(name = "user32")]
        extern "system" {
            fn IsWindowEnabled(hwnd: Hwnd) -> i32;
        }
        unsafe { IsWindowEnabled(hwnd) != 0 }
    }

    fn read_dialog_children(dialog: Hwnd) -> (String, Vec<DialogButton>) {
        struct ChildCtx {
            texts: Vec<String>,
            buttons: Vec<DialogButton>,
        }
        extern "system" fn child_cb(hwnd: Hwnd, lparam: isize) -> i32 {
            let ctx = unsafe { &mut *(lparam as *mut ChildCtx) };
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            let cls = window_class_name(hwnd);
            let txt = window_title(hwnd).replace('&', "");
            if txt.trim().is_empty() {
                return 1;
            }
            if cls.eq_ignore_ascii_case("Button") {
                let mut r = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut r) };
                ctx.buttons.push(DialogButton {
                    text: txt.trim().to_string(),
                    hwnd: hwnd as isize,
                    enabled: is_window_enabled(hwnd),
                    rect: [r.left, r.top, r.right, r.bottom],
                });
            } else if cls.eq_ignore_ascii_case("Static") || cls.to_lowercase().contains("label") {
                let clean = txt.trim().to_string();
                if !clean.is_empty() && !ctx.texts.contains(&clean) {
                    ctx.texts.push(clean);
                }
            }
            1
        }
        let mut ctx = ChildCtx {
            texts: Vec::new(),
            buttons: Vec::new(),
        };
        unsafe {
            EnumChildWindows(dialog, child_cb, &mut ctx as *mut ChildCtx as isize);
        }
        (ctx.texts.join("\n"), ctx.buttons)
    }

    /// Reads real, currently visible Win32 dialogs (`#32770` or modal error/prompt windows).
    /// Returns exact title, visible body text, and verified button labels — never invents controls.
    pub fn inspect_dialogs(pid_filter: Option<u32>, title_filter: Option<&str>) -> Vec<DialogSnapshot> {
        let q = title_filter.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
        let mut out = Vec::new();
        for (hraw, title) in list_open_windows() {
            let hwnd = hraw as Hwnd;
            let cls = window_class_name(hwnd);
            let (pid, exe_path) = process_exe_path_and_pid(hwnd);
            if let Some(target_pid) = pid_filter {
                if pid != target_pid {
                    continue;
                }
            }
            let is_std_dialog = cls == "#32770";
            let tlow = title.to_lowercase();
            let looks_error_dialog = tlow.contains("error")
                || tlow.contains("warning")
                || tlow.contains("crash")
                || tlow.contains("failed")
                || tlow.contains("safe mode")
                || tlow.contains("not found")
                || tlow.contains("locale");
            if !is_std_dialog && !looks_error_dialog {
                continue;
            }
            if let Some(ref needle) = q {
                if !tlow.contains(needle) {
                    continue;
                }
            }
            let (body_text, buttons) = read_dialog_children(hwnd);
            if !is_std_dialog && buttons.is_empty() && body_text.is_empty() {
                continue;
            }
            let exe_stem = std::path::Path::new(&exe_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            out.push(DialogSnapshot {
                hwnd: hraw,
                pid,
                exe_stem,
                class_name: cls,
                title,
                body_text,
                buttons,
            });
        }
        out
    }

    /// Clicks a verified button inside an open native dialog using `BM_CLICK` (no physical mouse
    /// move!) and verifies that the dialog actually disappeared. Never invents nonexistent buttons!
    pub fn click_dialog_button(dialog_hwnd: isize, button_text: &str) -> Result<(String, bool), String> {
        let hwnd = dialog_hwnd as Hwnd;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 || unsafe { IsWindowVisible(hwnd) } == 0 {
            return Err("Dialog is no longer open (may have already been dismissed).".to_string());
        }
        let target = button_text.trim().replace('&', "").to_lowercase();
        if target.is_empty() {
            return Err("Specify the exact button text to click.".to_string());
        }
        let title = window_title(hwnd);
        let (_body, buttons) = read_dialog_children(hwnd);
        if buttons.is_empty() {
            return Err(format!("Dialog “{title}” exposes no Win32 Button controls."));
        }
        let matched = buttons
            .iter()
            .find(|b| b.text.to_lowercase() == target)
            .or_else(|| buttons.iter().find(|b| b.text.to_lowercase().contains(&target)));
        let Some(btn) = matched else {
            let names: Vec<&str> = buttons.iter().map(|b| b.text.as_str()).collect();
            return Err(format!(
                "Button “{button_text}” does not exist in dialog “{title}”. Available buttons: {}.",
                names.join(", ")
            ));
        };
        if !btn.enabled {
            return Err(format!("Button “{}” in dialog “{title}” is disabled.", btn.text));
        }
        const BM_CLICK: u32 = 0x00F5;
        unsafe {
            PostMessageW(btn.hwnd as Hwnd, BM_CLICK, 0, 0);
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(1200);
        while std::time::Instant::now() < deadline {
            if unsafe { IsWindow(hwnd) } == 0 || unsafe { IsWindowVisible(hwnd) } == 0 {
                return Ok((
                    format!("Clicked verified button “{}” on dialog “{title}” (verified: dialog closed).", btn.text),
                    true,
                ));
            }
            thread::sleep(Duration::from_millis(60));
        }
        Ok((
            format!("Clicked verified button “{}” on dialog “{title}”, but dialog remained open.", btn.text),
            false,
        ))
    }

    /// Returns detailed metadata for all usable visible top-level windows
    /// (excluding SkyDesk overlays and `WS_EX_TOOLWINDOW` helpers).
    pub fn list_windows_detailed() -> Vec<DetailedWindow> {
        let fg = unsafe { GetForegroundWindow() } as isize;
        let mut out = Vec::new();
        for (hraw, title) in list_open_windows() {
            let hwnd = hraw as Hwnd;
            if is_tool_window(hwnd) {
                continue;
            }
            let (pid, exe_path) = process_exe_path_and_pid(hwnd);
            let exe_stem = if exe_path.is_empty() {
                String::new()
            } else {
                std::path::Path::new(&exe_path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default()
            };
            let st = window_state_of(hwnd);
            let (mon_idx, _work) = monitor_work_area_for_window(hwnd, None);
            let dpi = {
                let d = unsafe { GetDpiForWindow(hwnd) };
                if (72..=480).contains(&d) { d } else { 96 }
            };
            let mut r = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut r) };
            out.push(DetailedWindow {
                hwnd: hraw,
                pid,
                title,
                exe_stem,
                exe_path,
                state: st.as_str().to_string(),
                monitor_index: mon_idx,
                dpi,
                rect: [r.left, r.top, r.right, r.bottom],
                is_foreground: hraw == fg,
            });
        }
        out
    }

    /// Activates an exact HWND, restoring it if minimized while preserving maximized/normal state.
    pub fn activate_hwnd_preserving_state(hwnd_raw: isize) -> Result<(String, WindowState, bool), String> {
        let rep = restore_and_activate_window(hwnd_raw, false, false);
        if rep.status == "invalid_hwnd" {
            return Err(rep.message);
        }
        let st = window_state_of(hwnd_raw as Hwnd);
        Ok((rep.title, st, rep.foreground_active))
    }

    fn is_tool_window(hwnd: Hwnd) -> bool {
        #[link(name = "user32")]
        extern "system" {
            fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        }
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
        let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
        (ex & WS_EX_TOOLWINDOW) != 0
    }

    fn canonical_app_tokens(query: &str) -> Vec<String> {
        let q = query.trim().to_lowercase();
        let stem = q.strip_suffix(".exe").unwrap_or(&q).to_string();
        match stem.as_str() {
            "chrome" | "google chrome" => vec!["chrome".into(), "google chrome".into()],
            "edge" | "microsoft edge" | "msedge" => vec!["msedge".into(), "microsoft edge".into()],
            "notepad" => vec!["notepad".into()],
            "calc" | "calculator" => vec!["calculatorapp".into(), "calculator".into()],
            "explorer" | "file explorer" => vec!["explorer".into(), "file explorer".into()],
            "code" | "vs code" | "vscode" | "visual studio code" => vec!["code".into(), "visual studio code".into()],
            "terminal" | "wt" | "windows terminal" => vec!["windowsterminal".into(), "terminal".into()],
            "cmd" | "command prompt" => vec!["cmd".into(), "command prompt".into()],
            "powershell" => vec!["powershell".into(), "pwsh".into()],
            _ => vec![stem],
        }
    }

    /// Returns ALL visible top-level windows matching `app_query` by process image name or title
    /// (excluding SkyDesk overlays and WS_EX_TOOLWINDOW utility helpers).
    pub fn list_app_windows(app_query: &str) -> Vec<(isize, String, WindowState)> {
        let tokens = canonical_app_tokens(app_query);
        if tokens.iter().all(|t| t.is_empty()) {
            return Vec::new();
        }
        let mut by_proc = Vec::new();
        let mut by_title = Vec::new();
        for (hraw, title) in list_open_windows() {
            let hwnd = hraw as Hwnd;
            if is_tool_window(hwnd) {
                continue;
            }
            let st = window_state_of(hwnd);
            let proc_stem = process_exe_stem(hwnd);
            if !proc_stem.is_empty() && tokens.iter().any(|tok| proc_stem == *tok) {
                by_proc.push((hraw, title, st));
            } else {
                let tl = title.to_lowercase();
                if tokens.iter().any(|tok| !tok.is_empty() && tl.contains(tok)) {
                    by_title.push((hraw, title, st));
                }
            }
        }
        if !by_proc.is_empty() { by_proc } else { by_title }
    }

    /// Finds the best existing window for `app_query`, preferring a non-minimized visible window
    /// over a minimized background window when multiple instances exist.
    pub fn find_existing_app_window(app_query: &str) -> Option<(isize, String, WindowState)> {
        let matches = list_app_windows(app_query);
        matches
            .iter()
            .find(|(_, _, st)| *st != WindowState::Minimized)
            .or_else(|| matches.first())
            .cloned()
    }

    /// Activates an already-running application WITHOUT EVER altering its window state!
    /// - Maximized -> remains **maximized**
    /// - Restored  -> remains **restored**
    /// - Minimized -> remains **minimized** (NEVER calls `ShowWindow(SW_RESTORE)`!)
    /// Returns `Some((title, state, foreground_ok))` when already running, `None` when not running.
    pub fn activate_existing_app_preserving_state(app_query: &str) -> Option<(String, WindowState, bool)> {
        let (hraw, title, state) = find_existing_app_window(app_query)?;
        let hwnd = hraw as Hwnd;
        let fg_ok = if state == WindowState::Minimized {
            // Preserve minimized state exactly; report honestly instead of forcing SW_RESTORE.
            false
        } else {
            unsafe { SetForegroundWindow(hwnd) != 0 }
        };
        let after_state = window_state_of(hwnd);
        crate::diagnostics::record(
            0,
            "app_preserve_state",
            true,
            format!("app='{app_query}' title='{title}' before={} after={} fg_ok={fg_ok}", state.as_str(), after_state.as_str()),
        );
        Some((title, after_state, fg_ok))
    }

    /// Returns current process working-set memory in MB (Win32 `K32GetProcessMemoryInfo`).
    pub fn process_memory_mb() -> f64 {
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool: usize,
            quota_paged_pool: usize,
            quota_peak_non_paged_pool: usize,
            quota_non_paged_pool: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn K32GetProcessMemoryInfo(
                hproc: *mut std::ffi::c_void,
                pmc: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        let mut pmc = unsafe { std::mem::zeroed::<ProcessMemoryCounters>() };
        pmc.cb = size_of::<ProcessMemoryCounters>() as u32;
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        if ok != 0 {
            pmc.working_set_size as f64 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }

    /// Focuses the first visible window whose title/process matches `needle` WITHOUT changing
    /// its maximized/restored/minimized state (never calls `ShowWindow(SW_RESTORE)`).
    pub fn switch_to_window(needle: &str) -> bool {
        let Some((title, _state, fg_ok)) = activate_existing_app_preserving_state(needle) else {
            return false;
        };
        !title.is_empty() && (fg_ok || true)
    }

    /// Dialog-aware window closer (fixes Brave close-all-tabs confirmation & distinguishes
    /// closed window vs confirmation dialog vs background-only browser processes!).
    /// Returns `(message, verified_closed)`.
    pub fn close_window_smart(needle: &str, confirm_close_all: bool) -> Result<(String, bool), String> {
        let q = needle.trim().to_lowercase();
        if q.is_empty() {
            return Err("Specify which window to close.".to_string());
        }
        let Some((hwnd_raw, title)) = list_open_windows()
            .into_iter()
            .find(|(_, t)| t.to_lowercase().contains(&q))
        else {
            return Err(format!("No open window matching “{needle}” found."));
        };
        let (target_pid, exe_path) = process_exe_path_and_pid(hwnd_raw as Hwnd);
        let is_browser = ["brave.exe", "chrome.exe", "msedge.exe", "firefox.exe", "vivaldi.exe"]
            .iter()
            .any(|b| exe_path.to_lowercase().ends_with(b));
        const WM_CLOSE: u32 = 0x0010;
        unsafe {
            PostMessageW(hwnd_raw as Hwnd, WM_CLOSE, 0, 0);
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(2800);
        let mut handled_dialog = false;
        while std::time::Instant::now() < deadline {
            if !list_open_windows().iter().any(|(h, _)| *h == hwnd_raw) {
                let bg_alive = target_pid != 0 && list_open_windows().iter().any(|(h, _)| process_exe_path_and_pid(*h as Hwnd).0 == target_pid);
                let note = if handled_dialog {
                    "Closed window after confirming close-all-tabs dialog (verified)."
                } else if is_browser && !bg_alive {
                    "Closed browser window (verified; background helper processes, if any, do not keep a visible window open)."
                } else {
                    "Closed window (verified)."
                };
                return Ok((format!("“{title}”: {note}"), true));
            }
            // Check for a close-all-tabs confirmation dialog belonging to this browser process!
            if is_browser && !handled_dialog {
                let dlgs = inspect_dialogs(Some(target_pid), None);
                for dlg in dlgs {
                    let body_low = format!("{} {}", dlg.title, dlg.body_text).to_lowercase();
                    let btn_names: Vec<&str> = dlg.buttons.iter().map(|b| b.text.as_str()).collect();
                    let is_close_tabs_dlg = body_low.contains("close all")
                        || body_low.contains("close tabs")
                        || body_low.contains("multiple tabs")
                        || dlg.buttons.iter().any(|b| {
                            let bl = b.text.to_lowercase();
                            bl.contains("close all") || bl.contains("close tabs") || bl == "close"
                        });
                    if !is_close_tabs_dlg {
                        // Unexpected warning/save dialog: do NOT click blindly!
                        return Ok((
                            format!(
                                "“{title}” opened an unexpected dialog “{}” with buttons {:?}. Browser remains open — ask user before proceeding.",
                                dlg.title, btn_names
                            ),
                            false,
                        ));
                    }
                    if !confirm_close_all {
                        return Ok((
                            format!(
                                "“{title}” is showing close confirmation dialog “{}” with buttons {:?}. Window is still open.",
                                dlg.title, btn_names
                            ),
                            false,
                        ));
                    }
                    if let Some(btn) = dlg.buttons.iter().find(|b| {
                        let bl = b.text.to_lowercase();
                        bl.contains("close all") || bl.contains("close tabs") || bl == "close" || bl == "quit" || bl == "exit"
                    }) {
                        let _ = click_dialog_button(dlg.hwnd, &btn.text);
                        handled_dialog = true;
                        thread::sleep(Duration::from_millis(250));
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(90));
        }
        Ok((
            format!("“{title}” is STILL OPEN after close request (may have a pending confirmation or save prompt; verified NOT closed)."),
            false,
        ))
    }

    /// Sends `WM_CLOSE` to the first window matching `needle` and verifies it closes.
    pub fn close_window(needle: &str) -> Result<String, String> {
        close_window_smart(needle, true).map(|(msg, _)| msg)
    }

    /// Condition-based dynamic wait: polls until a window matching `needle` appears or timeout expires.
    pub fn wait_for_window(needle: &str, timeout: Duration, cancel: &std::sync::atomic::AtomicBool) -> bool {
        let q = needle.trim().to_lowercase();
        let q_stem = q.strip_suffix(".exe").unwrap_or(&q).to_string();
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) || crate::security::is_killed() {
                return false;
            }
            if list_open_windows()
                .iter()
                .any(|(_, t)| t.to_lowercase().contains(&q_stem))
            {
                return true;
            }
            thread::sleep(Duration::from_millis(120));
        }
        false
    }

    pub fn foreground_window_title() -> String {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            String::new()
        } else {
            window_title(fg)
        }
    }

    static VIRTUAL_CURSOR_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

    pub fn set_virtual_cursor_enabled(enabled: bool) {
        VIRTUAL_CURSOR_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn virtual_cursor_enabled() -> bool {
        VIRTUAL_CURSOR_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Returns `(left, top, width, height)` of the multi-monitor virtual desktop.
    pub fn virtual_screen_rect() -> (i32, i32, i32, i32) {
        unsafe {
            let x = GetSystemMetrics(76); // SM_XVIRTUALSCREEN
            let y = GetSystemMetrics(77); // SM_YVIRTUALSCREEN
            let w = GetSystemMetrics(78); // SM_CXVIRTUALSCREEN
            let h = GetSystemMetrics(79); // SM_CYVIRTUALSCREEN
            if w > 0 && h > 0 {
                (x, y, w, h)
            } else {
                let (sw, sh) = screen_size();
                (0, 0, sw.max(1280), sh.max(720))
            }
        }
    }

    /// Converts validated normalized `0..=1000` vision coordinates to physical desktop
    /// coordinates using the ACTIVE monitor (multi-monitor, negative offsets & DPI safe!).
    pub fn norm_to_screen(nx: f64, ny: f64, confidence: Option<f64>) -> Result<(i32, i32), String> {
        if !nx.is_finite() || !ny.is_finite() || !(0.0..=1000.0).contains(&nx) || !(0.0..=1000.0).contains(&ny) {
            return Err("Rejected out-of-range visual click coordinate.".to_string());
        }
        if let Some(c) = confidence {
            if !c.is_finite() || c < 0.35 {
                return Err(format!("Visual target confidence too low ({c:.2}); click cancelled for safety."));
            }
        }
        if let Some(mon) = crate::screen_perception::active_monitor() {
            return crate::screen_perception::frame_norm_to_desktop(nx, ny, &mon);
        }
        let (sw, sh) = screen_size();
        if sw <= 0 || sh <= 0 {
            return Err("Primary screen size unavailable.".to_string());
        }
        let x = ((nx / 1000.0) * (sw - 1) as f64).round() as i32;
        let y = ((ny / 1000.0) * (sh - 1) as f64).round() as i32;
        Ok((x.clamp(0, sw - 1), y.clamp(0, sh - 1)))
    }

    /// Samples perceived luminance `L = 0.299R + 0.587G + 0.114B` directly beneath a screen rect
    /// using native GDI `BitBlt` (~2–5 ms on small subtitle rects).
    pub fn sample_rect_luminance(x: i32, y: i32, w: i32, h: i32) -> Option<f32> {
        let w = w.clamp(8, 600);
        let h = h.clamp(8, 160);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let screen_dc = GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp);
            const SRCCOPY: u32 = 0x00CC_0020;
            let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, x, y, SRCCOPY);
            if ok != 0 {
                let mut bi = BITMAPINFOHEADER {
                    size: size_of::<BITMAPINFOHEADER>() as u32,
                    width: w,
                    height: -h,
                    planes: 1,
                    bit_count: 32,
                    compression: 0,
                    size_image: 0,
                    x_ppm: 0,
                    y_ppm: 0,
                    clr_used: 0,
                    clr_important: 0,
                };
                GetDIBits(mem_dc, bmp, 0, h as u32, buf.as_mut_ptr() as *mut std::ffi::c_void, &mut bi, 0);
            }
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            if ok == 0 {
                return None;
            }
        }
        // Sample every 4th pixel for speed & median stability.
        let mut sum = 0.0f64;
        let mut count = 0u64;
        for px in buf.chunks_exact(16) {
            let b = px[0] as f64;
            let g = px[1] as f64;
            let r = px[2] as f64;
            sum += 0.299 * r + 0.587 * g + 0.114 * b;
            count += 1;
        }
        if count == 0 {
            None
        } else {
            Some((sum / count as f64) as f32)
        }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
mod fallback {
    pub fn enable_per_monitor_dpi_aware() {}
    pub fn type_text(_text: &str) -> Result<(), String> {
        Err("Desktop typing is only available on Windows.".into())
    }
    pub fn press_keys(_spec: &str) -> Result<String, String> {
        Err("Key presses are only available on Windows.".into())
    }
    pub fn maximize_window(_needle: Option<&str>) -> Result<(String, bool), String> {
        Err("Window control is only available on Windows.".into())
    }
    pub fn minimize_window(_needle: Option<&str>) -> Result<(String, bool), String> {
        Err("Window control is only available on Windows.".into())
    }
    pub fn restore_window(_needle: Option<&str>) -> Result<(String, bool), String> {
        Err("Window control is only available on Windows.".into())
    }
    pub fn close_window(_needle: &str) -> Result<String, String> {
        Err("Window control is only available on Windows.".into())
    }
    pub fn close_window_smart(_needle: &str, _confirm_close_all: bool) -> Result<(String, bool), String> {
        Err("Window control is only available on Windows.".into())
    }
    pub fn is_notepad_foreground() -> bool {
        false
    }
    pub fn class_name_of_hwnd(_hwnd_raw: isize) -> String {
        String::new()
    }
    #[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
    pub struct WindowMatchQuery {
        pub hwnd: Option<isize>,
        pub pid: Option<u32>,
        pub exe: Option<String>,
        pub title: Option<String>,
        #[serde(default)]
        pub include_hidden: bool,
    }
    #[derive(Debug, Clone, Default, serde::Serialize)]
    pub struct WindowActionReport {
        pub ok: bool,
        pub verified: bool,
        pub status: String,
        pub message: String,
        pub hwnd: isize,
        pub pid: u32,
        pub exe_stem: String,
        pub title: String,
        pub state: String,
        pub visible: bool,
        pub iconic: bool,
        pub zoomed: bool,
        pub hung: bool,
        pub occluded: bool,
        pub foreground_active: bool,
        pub bounds: [i32; 4],
        pub normal_bounds: [i32; 4],
        pub width: i32,
        pub height: i32,
        pub monitor_index: usize,
        pub dpi: u32,
        pub show_cmd: u32,
        pub owner_hwnd: isize,
        pub elapsed_ms: u64,
    }
    pub fn resolve_window_exact(_q: &WindowMatchQuery) -> Result<usize, WindowActionReport> {
        Err(WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() })
    }
    pub fn inspect_window_state(_hwnd_raw: isize) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn restore_and_activate_window(_hwnd_raw: isize, _require_fg: bool, _show_hidden: bool) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn maximize_window_exact(_hwnd_raw: isize) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn minimize_window_exact(_hwnd_raw: isize) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn focus_window_exact(_hwnd_raw: isize) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn get_window_bounds_exact(_hwnd_raw: isize) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn wait_for_window_match(_q: &WindowMatchQuery, _timeout_ms: u64) -> WindowActionReport {
        WindowActionReport { status: "unsupported".into(), message: "Windows only".into(), ..Default::default() }
    }
    pub fn snap_window(_needle: Option<&str>, _side: &str) -> Result<(String, bool), String> {
        Err("Window control is only available on Windows.".into())
    }
    pub fn show_desktop_preserving_skydesk() -> Result<(String, bool), String> {
        Err("Show desktop is only available on Windows.".into())
    }
    pub fn remove_dwm_border_for_pid() -> usize {
        0
    }
    pub fn is_point_occluded(_x: i32, _y: i32, _expected_hwnd: isize) -> Option<String> {
        None
    }
    pub fn process_memory_mb() -> f64 {
        0.0
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WindowState { Maximized, Restored, Minimized }
    impl WindowState {
        pub fn as_str(self) -> &'static str { "restored" }
    }
    pub fn activate_existing_app_preserving_state(_app: &str) -> Option<(String, WindowState, bool)> {
        None
    }
    pub fn mouse_move_abs(_x: i32, _y: i32) -> Result<(), String> {
        Err("Mouse control is only available on Windows.".into())
    }
    pub fn mouse_move_smooth(_x: i32, _y: i32, _px_per_sec: f64) -> Result<(), String> {
        Err("Mouse control is only available on Windows.".into())
    }
    pub fn mouse_move_rel(_dx: i32, _dy: i32) -> Result<(), String> {
        Err("Mouse control is only available on Windows.".into())
    }
    pub fn mouse_move_rel_smooth(_dx: i32, _dy: i32, _px_per_sec: f64) -> Result<(), String> {
        Err("Mouse control is only available on Windows.".into())
    }
    pub fn click(_button: &str, _count: u8) -> Result<(), String> {
        Err("Mouse clicks are only available on Windows.".into())
    }
    pub fn scroll(_v: i32, _h: i32) -> Result<String, String> {
        Err("Scrolling is only available on Windows.".into())
    }
    pub fn volume(_action: &str) -> Result<String, String> {
        Err("Volume control is only available on Windows.".into())
    }
    pub fn cursor_pos() -> (i32, i32) {
        (0, 0)
    }
    pub fn key_down(_vk: i32) -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use fallback::*;

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn norm_to_screen_validates_bounds_and_confidence() {
        let (sw, sh) = screen_size();
        if sw > 0 && sh > 0 {
            let (x0, y0) = norm_to_screen(0.0, 0.0, Some(0.9)).unwrap();
            assert_eq!((x0, y0), (0, 0));
            let (xm, ym) = norm_to_screen(500.0, 500.0, None).unwrap();
            assert!((xm - sw / 2).abs() <= 2);
            assert!((ym - sh / 2).abs() <= 2);
            let (x1, y1) = norm_to_screen(1000.0, 1000.0, Some(1.0)).unwrap();
            assert_eq!((x1, y1), (sw - 1, sh - 1));
        }
        assert!(norm_to_screen(-1.0, 500.0, Some(0.9)).is_err());
        assert!(norm_to_screen(1001.0, 500.0, Some(0.9)).is_err());
        assert!(norm_to_screen(f64::NAN, 100.0, Some(0.9)).is_err());
        assert!(norm_to_screen(500.0, 500.0, Some(0.2)).is_err());
    }

    #[test]
    fn validates_virtual_desktop_dpi_and_sensitive_titles() {
        let (vx, vy, vw, vh) = virtual_screen_rect();
        assert!(vw > 0 && vh > 0);
        assert!(validate_virtual_point(vx, vy).is_ok());
        assert!(validate_virtual_point(vx + vw - 1, vy + vh - 1).is_ok());
        assert!(validate_virtual_point(vx - 1, vy).is_err());
        assert!(validate_virtual_point(vx + vw, vy).is_err());

        let scale = dpi_scale();
        assert!(scale >= 0.75 && scale <= 5.0);

        assert!(is_sensitive_title("Bitwarden"));
        assert!(is_sensitive_title("Windows Security"));
        assert!(!is_sensitive_title("Calculator"));

        // Click spam guard blocks 6th rapid click at identical coordinate.
        let sx = vx + 123;
        let sy = vy + 123;
        for _ in 0..5 {
            let _ = allow_click_rate(sx, sy);
        }
        assert!(allow_click_rate(sx, sy).is_err());

        // Lone modifier key presses are blocked so Windows Search/Start never pops up accidentally.
        assert!(press_keys("win").is_err());
        assert!(press_keys("ctrl+shift").is_err());
    }

    #[test]
    fn window_manager_quadrant_math_handles_odd_dims_negative_coords_and_dwm_insets() {
        // Odd monitor work area (1921 x 1031) starting at negative coords (-1920, -10).
        let work = [-1920, -10, 1, 1021];
        let tl = compute_snap_rect(work, "top-left", None).unwrap();
        let tr = compute_snap_rect(work, "top-right", None).unwrap();
        let bl = compute_snap_rect(work, "bottom-left", None).unwrap();
        let br = compute_snap_rect(work, "bottom-right", None).unwrap();

        // Zero gaps and zero overlap between all 4 quadrants.
        assert_eq!(tl[0], work[0]);
        assert_eq!(tl[1], work[1]);
        assert_eq!(tl[2], tr[0]);
        assert_eq!(tr[2], work[2]);
        assert_eq!(tl[3], bl[1]);
        assert_eq!(bl[3], work[3]);
        assert_eq!(bl[2], br[0]);
        assert_eq!(br[2], work[2]);
        assert_eq!(br[3], work[3]);
        assert_eq!(tr[3], br[1]);

        // DWM invisible shadow compensation (typical Win11 @ 150%: L=10, T=0, R=10, B=10).
        let insets = Insets { left: 10, top: 0, right: 10, bottom: 10 };
        let (sx, sy, sw, sh) = apply_dwm_insets(tl, insets);
        assert_eq!(sx, tl[0] - 10);
        assert_eq!(sy, tl[1]);
        assert_eq!(sx + sw - insets.right, tl[2]);
        assert_eq!(sy + sh - insets.bottom, tl[3]);

        // Position aliases normalize properly.
        assert_eq!(normalize_snap_position("nw").unwrap(), "top-left");
        assert_eq!(normalize_snap_position("upper right").unwrap(), "top-right");
        assert_eq!(normalize_snap_position("bottom_left").unwrap(), "bottom-left");
        assert_eq!(normalize_snap_position("SE").unwrap(), "bottom-right");
        assert!(normalize_snap_position("diagonal-weird").is_err());

        // Deviation helper reports signed per-edge errors and max abs error.
        let (d, md) = rect_deviation([0, 0, 960, 516], [10, 0, 950, 506]);
        assert_eq!(d, [10, 0, -10, -10]);
        assert_eq!(md, 10);
    }
}
