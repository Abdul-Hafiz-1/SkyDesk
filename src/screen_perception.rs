//! Live screen perception subsystem for SkyDesk:
//! - Multi-monitor enumeration (offsets + dimensions + primary flag + DPI scale).
//! - Fast native Win32 GDI capture -> aspect-preserving resize (768px class) -> JPEG compression.
//! - Substantial-change detection via 32x18 grayscale thumbnail MAD (skips redundant frames).
//! - Sensitive-window privacy filter (password managers, sign-in, credentials, incognito).
//! - Quota-aware frame scheduler (default 2,000 ms, configurable, pauses cleanly on quota errors).

#![allow(dead_code)]

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::{imageops::FilterType, RgbaImage};
use std::time::{Duration, Instant};

pub const DEFAULT_FRAME_INTERVAL_MS: u64 = 2000;
pub const DEFAULT_SETTLE_MS: u64 = 350;
pub const DEFAULT_MAX_FRAME_DIM: u32 = 1024;
pub const DEFAULT_JPEG_QUALITY: u8 = 74;
pub const DEFAULT_CHANGE_THRESHOLD: f32 = 6.0;
pub const WINDOW_CHANGE_COOLDOWN_MS: u64 = 2500;
pub const TRANSCRIPT_CAPTURE_COOLDOWN_MS: u64 = 4500;
const THUMB_W: usize = 32;
const THUMB_H: usize = 18;

/// Adaptive live screen capture modes:
/// - `Idle`: zero continuous uploads.
/// - `Normal`: event-driven (after mutating actions, meaningful window switches, user request).
/// - `Precision`: temporary higher-frequency feed (~2 fps default) during drag/positioning.
/// - `Completion`: single final verification capture, then transitions back to `Normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Idle,
    Normal,
    Precision,
    Completion,
}

impl CaptureMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Normal => "normal",
            Self::Precision => "precision",
            Self::Completion => "completion",
        }
    }
}

static ACTIVE_MONITOR_IDX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LAST_OBS_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FRAMES_CAPTURED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FRAMES_TRANSMITTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FRAMES_ACKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_FRAME_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Explicit 6-stage visual pipeline telemetry (never conflates capture with model understanding!).
#[derive(Debug, Clone, serde::Serialize)]
pub struct FramePipelineMetrics {
    pub captured: u64,
    pub transmitted: u64,
    pub acked: u64,
    pub last_frame_bytes: u64,
    pub last_observation_id: u64,
    pub desktop_revision: u64,
}

pub fn record_frame_captured(byte_len: usize) {
    FRAMES_CAPTURED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    LAST_FRAME_BYTES.store(byte_len as u64, std::sync::atomic::Ordering::Relaxed);
}

pub fn record_frame_transmitted() {
    FRAMES_TRANSMITTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn record_frame_acked() {
    FRAMES_ACKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn frame_metrics() -> FramePipelineMetrics {
    FramePipelineMetrics {
        captured: FRAMES_CAPTURED.load(std::sync::atomic::Ordering::Relaxed),
        transmitted: FRAMES_TRANSMITTED.load(std::sync::atomic::Ordering::Relaxed),
        acked: FRAMES_ACKED.load(std::sync::atomic::Ordering::Relaxed),
        last_frame_bytes: LAST_FRAME_BYTES.load(std::sync::atomic::Ordering::Relaxed),
        last_observation_id: last_observation_id(),
        desktop_revision: crate::desktop_state::current_revision(),
    }
}

pub fn set_active_monitor_index(idx: usize) {
    ACTIVE_MONITOR_IDX.store(idx, std::sync::atomic::Ordering::Relaxed);
}

pub fn active_monitor_index() -> usize {
    ACTIVE_MONITOR_IDX.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn active_monitor() -> Option<MonitorInfo> {
    let mons = list_monitors();
    let idx = active_monitor_index();
    mons.get(idx)
        .or_else(|| mons.iter().find(|m| m.primary))
        .or_else(|| mons.first())
        .cloned()
}

pub fn last_observation_id() -> u64 {
    LAST_OBS_ID.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn next_observation_id() -> u64 {
    LAST_OBS_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// Captures a lightweight 32x18 grayscale thumbnail of the active monitor for real
/// post-action verification (e.g. verifying that `scroll` actually moved pixels on screen).
pub fn capture_active_thumbnail() -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        let mon = active_monitor()?;
        let rgba = capture_monitor_rgba(&mon).ok()?;
        Some(compute_thumbnail(&rgba))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi_scale: f32,
    pub primary: bool,
}

#[derive(Debug, Clone)]
pub struct ScreenFrame {
    pub seq: u64,
    pub mime: &'static str,
    pub base64: String,
    pub byte_len: usize,
    pub width: u32,
    pub height: u32,
    pub monitor: MonitorInfo,
    pub diff_score: f32,
    pub window_title: String,
    pub uia_hint: String,
}

/// Converts a UIA snapshot JSON string into a compact coordinate hint list
/// (`id:Role"Name"@(nx,ny)`) mapped to exact normalized `0..=1000` monitor coordinates,
/// eliminating visual button-guessing errors on small window buttons/icons.
pub fn format_uia_coord_hint(uia_json: &str, mon: &MonitorInfo, max_items: usize) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(uia_json) else {
        return String::new();
    };
    if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        return String::new();
    }
    let Some(elems) = v.get("elements").and_then(|e| e.as_array()) else {
        return String::new();
    };
    if mon.width <= 1 || mon.height <= 1 {
        return String::new();
    }
    let handle = v.get("handle").and_then(|h| h.as_i64()).unwrap_or(0);
    let mut parts: Vec<String> = Vec::new();
    for el in elems.iter().take(max_items) {
        let Some(bounds) = el.get("bounds").and_then(|b| b.as_array()) else {
            continue;
        };
        if bounds.len() != 4 {
            continue;
        }
        let l = bounds[0].as_f64().unwrap_or(0.0);
        let t = bounds[1].as_f64().unwrap_or(0.0);
        let r = bounds[2].as_f64().unwrap_or(0.0);
        let b = bounds[3].as_f64().unwrap_or(0.0);
        let cx = (l + r) * 0.5;
        let cy = (t + b) * 0.5;
        let nx = (((cx - mon.x as f64) / (mon.width - 1) as f64) * 1000.0).round();
        let ny = (((cy - mon.y as f64) / (mon.height - 1) as f64) * 1000.0).round();
        if !(0.0..=1000.0).contains(&nx) || !(0.0..=1000.0).contains(&ny) {
            continue;
        }
        let id = el.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
        let role = el.get("role").and_then(|x| x.as_str()).unwrap_or("");
        let name = el.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
        let short_name: String = name.chars().take(28).collect();
        parts.push(format!("#{id} {role} \"{short_name}\"@({nx:.0},{ny:.0})"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("UIA(handle={handle}): {}", parts.join("; "))
    }
}

/// Computes target dimensions preserving aspect ratio so `max(w, h) <= max_dim`.
pub fn fit_within_max_dim(src_w: u32, src_h: u32, max_dim: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || max_dim == 0 {
        return (1, 1);
    }
    let longest = src_w.max(src_h);
    if longest <= max_dim {
        return (src_w, src_h);
    }
    let scale = max_dim as f64 / longest as f64;
    let w = ((src_w as f64 * scale).round() as u32).max(1);
    let h = ((src_h as f64 * scale).round() as u32).max(1);
    (w, h)
}

/// Computes a compact 32x18 perceived-luminance thumbnail for cheap frame-diffing (< 1 ms).
pub fn compute_thumbnail(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width().max(1), img.height().max(1));
    let mut out = Vec::with_capacity(THUMB_W * THUMB_H);
    for ty in 0..THUMB_H {
        let sy = ((ty as u32 * h) / THUMB_H as u32).min(h - 1);
        for tx in 0..THUMB_W {
            let sx = ((tx as u32 * w) / THUMB_W as u32).min(w - 1);
            let p = img.get_pixel(sx, sy);
            let lum = 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
            out.push(lum.round().clamp(0.0, 255.0) as u8);
        }
    }
    out
}

/// Mean absolute pixel difference (`0.0..=255.0`) between two thumbnails.
pub fn thumbnail_diff(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 255.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| (x as i32 - y as i32).unsigned_abs() as u64)
        .sum();
    sum as f32 / a.len() as f32
}

/// Encodes an RGBA frame to aspect-preserved 768px-class JPEG bytes.
pub fn encode_resized_jpeg(img: &RgbaImage, max_dim: u32, quality: u8) -> Result<(Vec<u8>, u32, u32), String> {
    let (tw, th) = fit_within_max_dim(img.width(), img.height(), max_dim);
    let resized = if (tw, th) == (img.width(), img.height()) {
        img.clone()
    } else {
        image::imageops::resize(img, tw, th, FilterType::Triangle)
    };
    // Convert RGBA -> RGB for JPEG.
    let mut rgb = Vec::with_capacity((tw * th * 3) as usize);
    for px in resized.pixels() {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut out = Vec::with_capacity(24 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality.clamp(35, 92));
    enc.encode(&rgb, tw, th, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok((out, tw, th))
}

/// Converts normalized `0..=1000` coordinates inside a captured monitor frame into exact
/// physical Windows virtual-desktop coordinates (supporting negative monitor offsets).
pub fn frame_norm_to_desktop(nx: f64, ny: f64, mon: &MonitorInfo) -> Result<(i32, i32), String> {
    if !nx.is_finite() || !ny.is_finite() || !(0.0..=1000.0).contains(&nx) || !(0.0..=1000.0).contains(&ny) {
        return Err("Normalized frame coordinates must be finite and within 0..=1000.".to_string());
    }
    if mon.width <= 0 || mon.height <= 0 {
        return Err("Monitor dimensions are invalid.".to_string());
    }
    let x = mon.x + ((nx / 1000.0) * (mon.width - 1) as f64).round() as i32;
    let y = mon.y + ((ny / 1000.0) * (mon.height - 1) as f64).round() as i32;
    Ok((x, y))
}

/// Blocks unnecessary screen capture/typing when foreground window is likely sensitive.
pub fn is_sensitive_window(title: &str) -> bool {
    crate::win::is_sensitive_title(title)
}

#[cfg(windows)]
mod win_mon {
    use std::mem::size_of;

    #[repr(C)]
    pub struct RECT {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    #[repr(C)]
    pub struct MONITORINFOEXW {
        pub cb_size: u32,
        pub rc_monitor: RECT,
        pub rc_work: RECT,
        pub dw_flags: u32,
        pub sz_device: [u16; 32],
    }

    pub type Hmonitor = *mut std::ffi::c_void;
    pub type Hdc = *mut std::ffi::c_void;

    #[link(name = "user32")]
    extern "system" {
        pub fn EnumDisplayMonitors(
            hdc: Hdc,
            clip: *const RECT,
            cb: extern "system" fn(Hmonitor, Hdc, *mut RECT, isize) -> i32,
            data: isize,
        ) -> i32;
        pub fn GetMonitorInfoW(hmon: Hmonitor, info: *mut MONITORINFOEXW) -> i32;
    }

    pub fn enum_all() -> Vec<(isize, MONITORINFOEXW)> {
        extern "system" fn cb(hmon: Hmonitor, _hdc: Hdc, _rc: *mut RECT, data: isize) -> i32 {
            let out = unsafe { &mut *(data as *mut Vec<(isize, MONITORINFOEXW)>) };
            let mut info = MONITORINFOEXW {
                cb_size: size_of::<MONITORINFOEXW>() as u32,
                rc_monitor: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                rc_work: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                dw_flags: 0,
                sz_device: [0u16; 32],
            };
            if unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
                out.push((hmon as isize, info));
            }
            1
        }
        let mut out = Vec::new();
        unsafe {
            EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), cb, &mut out as *mut _ as isize);
        }
        out
    }
}

#[cfg(windows)]
pub fn list_monitor_work_areas() -> Vec<(isize, [i32; 4], bool)> {
    win_mon::enum_all()
        .into_iter()
        .map(|(h, info)| {
            (
                h,
                [info.rc_work.left, info.rc_work.top, info.rc_work.right, info.rc_work.bottom],
                (info.dw_flags & 1) != 0,
            )
        })
        .collect()
}

#[cfg(windows)]
pub fn monitor_work_area_for_hmon(hmon: *mut std::ffi::c_void) -> Option<[i32; 4]> {
    list_monitor_work_areas()
        .into_iter()
        .find(|(h, _, _)| *h == hmon as isize)
        .map(|(_, w, _)| w)
}

#[cfg(windows)]
fn monitor_dpi_scale(hmon: *mut std::ffi::c_void) -> f32 {
    #[link(name = "shcore")]
    extern "system" {
        fn GetDpiForMonitor(hmon: *mut std::ffi::c_void, dpi_type: i32, dx: *mut u32, dy: *mut u32) -> i32;
    }
    let mut dx: u32 = 0;
    let mut dy: u32 = 0;
    const MDT_EFFECTIVE_DPI: i32 = 0;
    let hr = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    if hr == 0 && (72..=480).contains(&dx) {
        dx as f32 / 96.0
    } else {
        crate::win::dpi_scale()
    }
}

#[cfg(windows)]
pub fn list_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    for (h, info) in win_mon::enum_all() {
        let w = (info.rc_monitor.right - info.rc_monitor.left).max(0);
        let h_px = (info.rc_monitor.bottom - info.rc_monitor.top).max(0);
        if w > 0 && h_px > 0 {
            let end = info.sz_device.iter().position(|&c| c == 0).unwrap_or(info.sz_device.len());
            let dev = String::from_utf16_lossy(&info.sz_device[..end]);
            let primary = (info.dw_flags & 1) != 0;
            monitors.push(MonitorInfo {
                index: monitors.len(),
                name: if primary { format!("Primary ({dev} {w}×{h_px})") } else { format!("Monitor {} ({dev} {w}×{h_px})", monitors.len() + 1) },
                x: info.rc_monitor.left,
                y: info.rc_monitor.top,
                width: w,
                height: h_px,
                dpi_scale: monitor_dpi_scale(h as *mut std::ffi::c_void),
                primary,
            });
        }
    }
    if monitors.is_empty() {
        let (vx, vy, vw, vh) = crate::win::virtual_screen_rect();
        monitors.push(MonitorInfo {
            index: 0,
            name: format!("Primary ({vw}×{vh})"),
            x: vx,
            y: vy,
            width: vw,
            height: vh,
            dpi_scale: crate::win::dpi_scale(),
            primary: true,
        });
    }
    monitors
}

#[cfg(not(windows))]
pub fn list_monitors() -> Vec<MonitorInfo> {
    vec![]
}

#[cfg(windows)]
pub fn capture_monitor_rgba(mon: &MonitorInfo) -> Result<RgbaImage, String> {
    use std::mem::size_of;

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

    let (w, h) = (mon.width, mon.height);
    if w <= 0 || h <= 0 {
        return Err("Invalid monitor size.".to_string());
    }
    let mut buf = vec![0u8; (w * h * 4) as usize];
    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, bmp);
        const SRCCOPY: u32 = 0x00CC_0020;
        let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, mon.x, mon.y, SRCCOPY);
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
            return Err("GDI BitBlt monitor capture failed.".to_string());
        }
    }
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    RgbaImage::from_raw(w as u32, h as u32, buf).ok_or_else(|| "Could not build RgbaImage.".to_string())
}

/// Quota-aware frame scheduler: captures every `interval`, skips unchanged or sensitive screens,
/// pauses uploads cleanly when quota is exhausted.
pub struct ScreenScheduler {
    pub interval: Duration,
    pub max_dim: u32,
    pub jpeg_quality: u8,
    pub change_threshold: f32,
    pub monitor_index: usize,
    /// When true (default), uploads ONLY on user requests / post-action settle / window switch
    /// instead of continuously polling every 2 s while idle!
    pub event_driven: bool,
    pub mode: CaptureMode,
    pub precision_fps: f32,
    pub precision_until: Option<Instant>,
    pub settle_ms: u64,
    pub pending_event_capture: Option<std::time::Instant>,
    pub paused_quota: bool,
    pub frames_sent: u64,
    pub skipped_unchanged: u64,
    pub skipped_sensitive: u64,
    last_window: String,
    last_window_capture: Option<Instant>,
    last_transcript_capture: Option<Instant>,
    last_capture: Option<Instant>,
    last_thumb: Option<Vec<u8>>,
    seq: u64,
}

impl Default for ScreenScheduler {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(DEFAULT_FRAME_INTERVAL_MS),
            max_dim: DEFAULT_MAX_FRAME_DIM,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            change_threshold: DEFAULT_CHANGE_THRESHOLD,
            monitor_index: 0,
            event_driven: true,
            mode: CaptureMode::Idle,
            precision_fps: 2.0,
            precision_until: None,
            settle_ms: DEFAULT_SETTLE_MS,
            pending_event_capture: None,
            paused_quota: false,
            frames_sent: 0,
            skipped_unchanged: 0,
            skipped_sensitive: 0,
            last_window: String::new(),
            last_window_capture: None,
            last_transcript_capture: None,
            last_capture: None,
            last_thumb: None,
            seq: 0,
        }
    }
}

impl ScreenScheduler {
    pub fn reset(&mut self) {
        self.last_capture = None;
        self.last_thumb = None;
        self.pending_event_capture = None;
        self.last_window.clear();
        self.last_window_capture = None;
        self.last_transcript_capture = None;
        self.paused_quota = false;
    }

    pub fn set_interval_ms(&mut self, ms: u64) {
        self.interval = Duration::from_millis(ms.clamp(1000, 30_000));
    }

    pub fn enter_precision_mode(&mut self, max_secs: u64, fps: f32) {
        self.precision_fps = fps.clamp(0.5, 4.0);
        self.mode = CaptureMode::Precision;
        self.precision_until = Some(Instant::now() + Duration::from_secs(max_secs.clamp(2, 20)));
        crate::diagnostics::record(0, "capture_mode", true, format!("mode=precision fps={:.1}", self.precision_fps));
    }

    pub fn exit_precision_mode(&mut self) {
        if self.mode == CaptureMode::Precision {
            self.mode = CaptureMode::Completion;
            self.precision_until = None;
            self.request_capture_in(0);
            crate::diagnostics::record(0, "capture_mode", true, "mode=completion -> normal");
        }
    }

    pub fn active_mode_label(&mut self) -> &'static str {
        if self.mode == CaptureMode::Precision
            && self.precision_until.is_some_and(|u| Instant::now() >= u)
        {
            self.mode = CaptureMode::Normal;
            self.precision_until = None;
        }
        self.mode.as_str()
    }

    /// Requests a fresh event-driven capture after `delay_ms` (0 = immediate on next poll).
    pub fn request_capture_in(&mut self, delay_ms: u64) {
        let when = Instant::now() + Duration::from_millis(delay_ms.min(2000));
        self.pending_event_capture = Some(match self.pending_event_capture {
            Some(existing) if existing < when => existing,
            _ => when,
        });
    }

    /// Debounced capture trigger for streaming `inputTranscription` word chunks so a
    /// single spoken sentence uploads at most 1 snapshot instead of 5-10 frames.
    pub fn request_transcript_capture(&mut self) -> bool {
        if let Some(last) = self.last_transcript_capture {
            if last.elapsed() < Duration::from_millis(TRANSCRIPT_CAPTURE_COOLDOWN_MS) {
                return false;
            }
        }
        self.last_transcript_capture = Some(Instant::now());
        self.request_capture_in(0);
        true
    }

    pub fn poll_next(&mut self, force: bool) -> Result<Option<ScreenFrame>, String> {
        if self.paused_quota && !force {
            return Ok(None);
        }
        let fg = crate::win::foreground_window_title();
        let is_own_window = fg == "SkyDesk" || fg == "SkyDesk Cursor";
        let window_cooldown_ok = self
            .last_window_capture
            .map(|t| t.elapsed() >= Duration::from_millis(WINDOW_CHANGE_COOLDOWN_MS))
            .unwrap_or(true);
        let window_changed = !fg.is_empty() && !is_own_window && fg != self.last_window && window_cooldown_ok;

        let event_due = self
            .pending_event_capture
            .is_some_and(|when| Instant::now() >= when);

        if !force {
            // Auto-expire temporary precision mode once operation ends or safety cap hits.
            if self.mode == CaptureMode::Precision
                && self.precision_until.is_some_and(|u| Instant::now() >= u)
            {
                self.mode = CaptureMode::Normal;
                self.precision_until = None;
                crate::diagnostics::record(0, "capture_mode", true, "precision expired -> normal");
            }
            if self.mode == CaptureMode::Precision {
                let period = Duration::from_millis((1000.0 / self.precision_fps.clamp(0.5, 4.0)).round() as u64);
                let elapsed_ok = self.last_capture.map(|t| t.elapsed() >= period).unwrap_or(true);
                if !elapsed_ok && !event_due {
                    return Ok(None);
                }
                if event_due {
                    self.pending_event_capture = None;
                }
            } else if self.event_driven {
                if !event_due && !window_changed {
                    return Ok(None);
                }
                if event_due {
                    self.pending_event_capture = None;
                }
                if self.mode == CaptureMode::Completion {
                    self.mode = CaptureMode::Normal;
                }
            } else if let Some(last) = self.last_capture {
                if last.elapsed() < self.interval && !event_due {
                    return Ok(None);
                }
                if event_due {
                    self.pending_event_capture = None;
                }
            }
        } else {
            self.pending_event_capture = None;
        }
        self.last_capture = Some(Instant::now());
        if !fg.is_empty() && !is_own_window {
            self.last_window = fg.clone();
            if window_changed {
                self.last_window_capture = Some(Instant::now());
            }
        }

        if is_sensitive_window(&fg) {
            self.skipped_sensitive += 1;
            return Ok(None);
        }

        set_active_monitor_index(self.monitor_index);

        #[cfg(windows)]
        {
            let monitors = list_monitors();
            let mon = monitors
                .get(self.monitor_index)
                .or_else(|| monitors.first())
                .cloned()
                .ok_or_else(|| "No monitor available.".to_string())?;
            let rgba = capture_monitor_rgba(&mon)?;
            let thumb = compute_thumbnail(&rgba);
            let diff = match self.last_thumb.as_ref() {
                Some(prev) => thumbnail_diff(prev, &thumb),
                None => 255.0,
            };
            if !force && !event_due && diff < self.change_threshold {
                self.skipped_unchanged += 1;
                return Ok(None);
            }
            let (jpeg, w, h) = encode_resized_jpeg(&rgba, self.max_dim, self.jpeg_quality)?;
            self.last_thumb = Some(thumb);
            self.seq = next_observation_id();
            self.frames_sent += 1;
            let sched_res = Ok(Some(ScreenFrame {
                seq: self.seq,
                mime: "image/jpeg",
                byte_len: jpeg.len(),
                base64: STANDARD.encode(&jpeg),
                width: w,
                height: h,
                monitor: mon,
                diff_score: diff,
                window_title: fg,
                uia_hint: String::new(),
            }));
            if self.mode == CaptureMode::Completion {
                self.mode = CaptureMode::Normal;
            }
            sched_res
        }
        #[cfg(not(windows))]
        {
            Err("Screen capture is only supported on Windows.".to_string())
        }
    }
}

/// Captures a guaranteed-fresh post-action `Observation` (screenshot + optional compact UIA hint)
/// strictly associated with `exec_id`. Never returns a stale cached frame on failure.
pub fn capture_post_action_observation(
    exec_id: u64,
    monitor_index: usize,
    max_dim: u32,
    quality: u8,
    include_uia: bool,
) -> (crate::agent::controller::Observation, Option<ScreenFrame>) {
    use crate::agent::controller::Observation;
    #[cfg(not(windows))]
    {
        let _ = (monitor_index, max_dim, quality, include_uia);
        return (Observation::failed(exec_id, "Screen capture unavailable on this OS."), None);
    }
    #[cfg(windows)]
    {
        let t_scr = Instant::now();
        let fg = crate::win::foreground_window_title();
        if is_sensitive_window(&fg) {
            return (Observation::failed(exec_id, "Skipped capture on sensitive window."), None);
        }
        let monitors = list_monitors();
        let Some(mon) = monitors.get(monitor_index).or_else(|| monitors.first()).cloned() else {
            return (Observation::failed(exec_id, "No monitor available for capture."), None);
        };
        let rgba = match capture_monitor_rgba(&mon) {
            Ok(img) => img,
            Err(e) => return (Observation::failed(exec_id, e), None),
        };
        let (jpeg, w, h) = match encode_resized_jpeg(&rgba, max_dim, quality) {
            Ok(v) => v,
            Err(e) => return (Observation::failed(exec_id, e), None),
        };
        let screen_ms = t_scr.elapsed().as_millis() as u64;

        let mut uia_hint = String::new();
        let mut uia_ms = 0u64;
        if include_uia && !fg.is_empty() && fg != "SkyDesk" && fg != "SkyDesk Cursor" {
            let t_uia = Instant::now();
            if let Ok(raw) = crate::uia_worker::snapshot(24) {
                uia_hint = format_uia_coord_hint(&raw, &mon, 24);
            }
            uia_ms = t_uia.elapsed().as_millis() as u64;
        }
        let obs_id = next_observation_id();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let obs = Observation {
            observation_id: obs_id,
            execution_id: exec_id,
            captured_at_ms: now_ms,
            capture_ok: true,
            capture_error: String::new(),
            window_title: fg.clone(),
            monitor_index: mon.index,
            frame_w: w,
            frame_h: h,
            uia_summary: uia_hint.clone(),
            screen_latency_ms: screen_ms,
            uia_latency_ms: uia_ms,
            diff_score: 0.0,
        };
        let frame = ScreenFrame {
            seq: obs_id,
            mime: "image/jpeg",
            byte_len: jpeg.len(),
            base64: STANDARD.encode(&jpeg),
            width: w,
            height: h,
            monitor: mon,
            diff_score: 0.0,
            window_title: fg,
            uia_hint,
        };
        crate::diagnostics::record(
            exec_id,
            "obs_captured",
            true,
            format!("obs=#{obs_id} exec=#{exec_id} scr={screen_ms}ms uia={uia_ms}ms {w}x{h}"),
        );
        (obs, Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizes_preserving_aspect_ratio() {
        assert_eq!(fit_within_max_dim(1920, 1080, 768), (768, 432));
        assert_eq!(fit_within_max_dim(1080, 1920, 768), (432, 768));
        assert_eq!(fit_within_max_dim(640, 480, 768), (640, 480));
    }

    #[test]
    fn detects_screen_changes_and_encodes_jpeg() {
        let mut a = RgbaImage::new(64, 36);
        let mut b = RgbaImage::new(64, 36);
        for p in a.pixels_mut() {
            *p = image::Rgba([20, 20, 20, 255]);
        }
        for p in b.pixels_mut() {
            *p = image::Rgba([22, 22, 22, 255]);
        }
        let ta = compute_thumbnail(&a);
        let tb = compute_thumbnail(&b);
        assert!(thumbnail_diff(&ta, &tb) < DEFAULT_CHANGE_THRESHOLD);

        for p in b.pixels_mut() {
            *p = image::Rgba([220, 40, 40, 255]);
        }
        let tc = compute_thumbnail(&b);
        assert!(thumbnail_diff(&ta, &tc) > 50.0);

        let (jpg, w, h) = encode_resized_jpeg(&b, 768, 72).unwrap();
        assert_eq!((w, h), (64, 36));
        assert!(jpg.len() > 2 && jpg[0] == 0xFF && jpg[1] == 0xD8, "must be valid JPEG header");
    }

    #[test]
    fn converts_multi_monitor_negative_offsets_correctly() {
        let left_mon = MonitorInfo {
            index: 1,
            name: "Left".into(),
            x: -1920,
            y: 100,
            width: 1920,
            height: 1080,
            dpi_scale: 1.25,
            primary: false,
        };
        assert_eq!(frame_norm_to_desktop(0.0, 0.0, &left_mon).unwrap(), (-1920, 100));
        assert_eq!(frame_norm_to_desktop(1000.0, 1000.0, &left_mon).unwrap(), (-1, 1179));
        assert!(frame_norm_to_desktop(-5.0, 500.0, &left_mon).is_err());
    }

    #[test]
    fn filters_sensitive_window_titles() {
        assert!(is_sensitive_window("1Password — Locked"));
        assert!(is_sensitive_window("Windows Security"));
        assert!(is_sensitive_window("Sign in - Google Accounts - Microsoft Edge"));
        assert!(is_sensitive_window("Bitwarden Vault"));
        assert!(!is_sensitive_window("Notepad - notes.txt"));
    }

    #[test]
    fn event_driven_scheduler_sends_zero_idle_frames_and_fires_on_request() {
        let mut sched = ScreenScheduler::default();
        assert!(sched.event_driven);
        // Simulate already having seen the current foreground window with no pending event.
        sched.last_window = crate::win::foreground_window_title();
        sched.last_capture = Some(Instant::now());
        assert!(sched.poll_next(false).unwrap().is_none(), "event-driven mode must send 0 idle frames");

        // Request an immediate event-driven capture (e.g. after a user instruction or tool action).
        sched.request_capture_in(0);
        assert!(sched.pending_event_capture.is_some());

        // Transcript trigger debounces streaming chunks (at most 1 frame per cooldown window).
        assert!(sched.request_transcript_capture());
        assert!(!sched.request_transcript_capture());
    }

    #[test]
    fn formats_uia_bounds_into_normalized_monitor_coords() {
        let mon = MonitorInfo {
            index: 0,
            name: "Primary".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_scale: 1.5,
            primary: true,
        };
        let sample = r#"{"ok":true,"handle":42,"elements":[{"id":1,"name":"Maximize","role":"Button","bounds":[1800,0,1860,40]}]}"#;
        let hint = format_uia_coord_hint(sample, &mon, 10);
        assert!(hint.contains("handle=42"));
        assert!(hint.contains("#1 Button \"Maximize\"@(954,19)"), "got: {hint}");
    }
}
