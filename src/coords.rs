//! Single authoritative coordinate transformation & calibration module for SkyDesk.
//!
//! Reconciles screenshot pixels, normalized `0..=1000` vision coordinates, per-monitor
//! DPI scaling, negative multi-monitor offsets, and physical Windows desktop coordinates.
//! Never adds arbitrary pixel offsets — logs intended vs actual `GetCursorPos()` readback!

#![allow(dead_code)]

use crate::diagnostics;
use crate::screen_perception::{self, MonitorInfo};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct CalibrationLog {
    pub target: String,
    pub source: String,
    pub monitor_index: usize,
    pub monitor_name: String,
    pub dpi_scale: f32,
    pub screenshot_w: u32,
    pub screenshot_h: u32,
    pub target_rect: Option<[i32; 4]>,
    pub intended_x: i32,
    pub intended_y: i32,
    pub actual_x: i32,
    pub actual_y: i32,
    pub error_px: f64,
    pub verified: bool,
}

/// Maps screenshot pixel coordinates `(px, py)` inside a resized frame `(img_w, img_h)`
/// onto exact physical Windows desktop coordinates on `mon`.
pub fn screenshot_px_to_desktop(
    px: f64,
    py: f64,
    img_w: u32,
    img_h: u32,
    mon: &MonitorInfo,
) -> Result<(i32, i32), String> {
    if !px.is_finite() || !py.is_finite() || img_w == 0 || img_h == 0 {
        return Err("Invalid screenshot dimensions or pixel coordinates.".to_string());
    }
    if mon.width <= 0 || mon.height <= 0 {
        return Err("Invalid monitor dimensions.".to_string());
    }
    let nx = (px / (img_w.max(2) - 1) as f64).clamp(0.0, 1.0);
    let ny = (py / (img_h.max(2) - 1) as f64).clamp(0.0, 1.0);
    let x = mon.x + (nx * (mon.width - 1) as f64).round() as i32;
    let y = mon.y + (ny * (mon.height - 1) as f64).round() as i32;
    Ok((x, y))
}

/// Maps browser CSS viewport coordinates `(css_x, css_y)` to physical desktop coordinates
/// accounting for viewport origin, device pixel ratio (`dpr`), and page zoom.
pub fn browser_css_to_desktop(
    css_x: f64,
    css_y: f64,
    viewport_origin_x: i32,
    viewport_origin_y: i32,
    dpr: f64,
    zoom: f64,
) -> Result<(i32, i32), String> {
    if !css_x.is_finite() || !css_y.is_finite() || !dpr.is_finite() || dpr <= 0.0 || !zoom.is_finite() || zoom <= 0.0 {
        return Err("Invalid browser CSS coordinate/DPI/zoom parameters.".to_string());
    }
    let scale = dpr * zoom;
    let x = viewport_origin_x + (css_x * scale).round() as i32;
    let y = viewport_origin_y + (css_y * scale).round() as i32;
    Ok((x, y))
}

/// Returns the safe interactive center of a bounding rectangle `[left, top, right, bottom]`,
/// inset slightly from edges so clicks never graze invisible borders or resize handles.
pub fn safe_rect_center(rect: [i32; 4]) -> Result<(i32, i32), String> {
    let [l, t, r, b] = rect;
    if r <= l || b <= t {
        return Err(format!("Invalid empty target rectangle {rect:?}."));
    }
    let cx = ((l as i64 + r as i64) / 2) as i32;
    let cy = ((t as i64 + b as i64) / 2) as i32;
    Ok((cx.clamp(l, r - 1), cy.clamp(t, b - 1)))
}

/// Finds the monitor containing physical point `(x, y)` (falling back to active monitor).
pub fn monitor_for_point(x: i32, y: i32) -> Option<MonitorInfo> {
    let mons = screen_perception::list_monitors();
    mons.iter()
        .find(|m| x >= m.x && y >= m.y && x < m.x + m.width && y < m.y + m.height)
        .cloned()
        .or_else(screen_perception::active_monitor)
}

/// Records an authoritative calibration check comparing intended vs actual `GetCursorPos()`.
pub fn record_calibration(
    target: &str,
    source: &str,
    screenshot_dims: (u32, u32),
    target_rect: Option<[i32; 4]>,
    intended: (i32, i32),
    actual: (i32, i32),
) -> CalibrationLog {
    let mon = monitor_for_point(intended.0, intended.1);
    let err_px = (((actual.0 - intended.0) as f64).powi(2) + ((actual.1 - intended.1) as f64).powi(2)).sqrt();
    let verified = err_px <= 2.0;
    let entry = CalibrationLog {
        target: target.to_string(),
        source: source.to_string(),
        monitor_index: mon.as_ref().map(|m| m.index).unwrap_or(0),
        monitor_name: mon.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| "unknown".into()),
        dpi_scale: mon.as_ref().map(|m| m.dpi_scale).unwrap_or(1.0),
        screenshot_w: screenshot_dims.0,
        screenshot_h: screenshot_dims.1,
        target_rect,
        intended_x: intended.0,
        intended_y: intended.1,
        actual_x: actual.0,
        actual_y: actual.1,
        error_px: (err_px * 100.0).round() / 100.0,
        verified,
    };
    diagnostics::record(
        0,
        "coord_calibration",
        verified,
        format!(
            "target='{target}' src={source} intended=({},{}) actual=({},{}) err={:.2}px dpi={:.2} mon={}",
            intended.0, intended.1, actual.0, actual.1, err_px, entry.dpi_scale, entry.monitor_index
        ),
    );
    entry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transforms_screenshot_browser_and_negative_monitor_coords() {
        let sec = MonitorInfo {
            index: 1,
            name: "Secondary".into(),
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_scale: 1.5,
            primary: false,
        };
        assert_eq!(screenshot_px_to_desktop(0.0, 0.0, 1024, 576, &sec).unwrap(), (-1920, 0));
        assert_eq!(screenshot_px_to_desktop(1023.0, 575.0, 1024, 576, &sec).unwrap(), (-1, 1079));
        let mid = screenshot_px_to_desktop(511.5, 287.5, 1024, 576, &sec).unwrap();
        assert!((mid.0 - (-961)).abs() <= 2 && (mid.1 - 540).abs() <= 2);

        // Browser CSS -> physical desktop with 1.5x DPR and 1.0 zoom
        assert_eq!(browser_css_to_desktop(100.0, 200.0, 40, 80, 1.5, 1.0).unwrap(), (190, 380));
        // Browser CSS with 1.25x zoom
        assert_eq!(browser_css_to_desktop(100.0, 200.0, 0, 0, 1.0, 1.25).unwrap(), (125, 250));

        // Safe rect center rejects empty rects
        assert_eq!(safe_rect_center([100, 200, 200, 240]).unwrap(), (150, 220));
        assert!(safe_rect_center([100, 200, 100, 240]).is_err());
    }
}
