//! Dedicated transparent, click-through, always-on-top virtual cursor overlay window
//! matching OpenAI Skydive's `CursorOverlayWindows` design:
//! - Renders a chunky rounded dark-navy/black triangle pointer with a crisp white glowing rim
//!   (independent from the user's physical laptop cursor).
//! - Plays an expanding cyan/white click ripple and press bounce on clicks.
//! - Uses the recovered Ghidra easing curve (`FUN_14076e2d0`: log-distance + exponential ease-out).
//! - Uses `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//!   so all mouse clicks pass straight through to the app beneath it and focus is never stolen.

#![allow(dead_code)]

use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread;

#[derive(Debug, Clone)]
pub enum CursorCmd {
    MoveTo { x: i32, y: i32, px_per_sec: f64 },
    Click { x: i32, y: i32 },
    Hide,
    CancelAndHide,
}

static CURSOR_TX: OnceLock<Sender<CursorCmd>> = OnceLock::new();

pub fn send(cmd: CursorCmd) {
    let tx = CURSOR_TX.get_or_init(spawn_overlay_thread);
    let _ = tx.send(cmd);
}

#[cfg(windows)]
fn spawn_overlay_thread() -> Sender<CursorCmd> {
    let (tx, rx) = mpsc::channel::<CursorCmd>();
    thread::spawn(move || {
        imp::run_loop(rx);
    });
    tx
}

#[cfg(not(windows))]
fn spawn_overlay_thread() -> Sender<CursorCmd> {
    let (tx, rx) = mpsc::channel::<CursorCmd>();
    thread::spawn(move || {
        while rx.recv().is_ok() {}
    });
    tx
}

#[cfg(windows)]
mod imp {
    use super::CursorCmd;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::mpsc::Receiver;
    use std::thread;
    use std::time::{Duration, Instant};

    type Hwnd = *mut c_void;
    type Hdc = *mut c_void;
    type Hbitmap = *mut c_void;
    type Hmodule = *mut c_void;
    type HwndInsertAfter = *mut c_void;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SW_HIDE: i32 = 0;
    const ULW_ALPHA: u32 = 2;
    const AC_SRC_OVER: u8 = 0;
    const AC_SRC_ALPHA: u8 = 1;
    const DIB_RGB_COLORS: u32 = 0;
    const BI_RGB: u32 = 0;
    const PM_REMOVE: u32 = 1;
    const HWND_TOPMOST: isize = -1;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_NOSIZE: u32 = 0x0001;

    const CANVAS: usize = 96;
    const HOT_X: f32 = 48.0;
    const HOT_Y: f32 = 48.0;

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct SIZE {
        cx: i32,
        cy: i32,
    }
    #[repr(C)]
    struct BLENDFUNCTION {
        op: u8,
        flags: u8,
        alpha: u8,
        format: u8,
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
    #[repr(C)]
    struct BITMAPINFO {
        header: BITMAPINFOHEADER,
        colors: [u32; 1],
    }
    #[repr(C)]
    struct WNDCLASSEXW {
        cb_size: u32,
        style: u32,
        wnd_proc: extern "system" fn(Hwnd, u32, usize, isize) -> isize,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        instance: Hmodule,
        icon: *mut c_void,
        cursor: *mut c_void,
        bg: *mut c_void,
        menu: *const u16,
        class_name: *const u16,
        icon_sm: *mut c_void,
    }
    #[repr(C)]
    struct MSG {
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: POINT,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(wc: *const WNDCLASSEXW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: *mut c_void,
            instance: Hmodule,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetWindowPos(hwnd: Hwnd, after: HwndInsertAfter, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn UpdateLayeredWindow(
            hwnd: Hwnd,
            hdc_dst: Hdc,
            ppt_dst: *const POINT,
            psize: *const SIZE,
            hdc_src: Hdc,
            ppt_src: *const POINT,
            cr_key: u32,
            pblend: *const BLENDFUNCTION,
            flags: u32,
        ) -> i32;
        fn PeekMessageW(msg: *mut MSG, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const MSG) -> i32;
        fn DispatchMessageW(msg: *const MSG) -> isize;
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hmodule;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn DeleteDC(hdc: Hdc) -> i32;
        fn CreateDIBSection(
            hdc: Hdc,
            pbmi: *const BITMAPINFO,
            usage: u32,
            ppv_bits: *mut *mut c_void,
            h_section: *mut c_void,
            offset: u32,
        ) -> Hbitmap;
        fn SelectObject(hdc: Hdc, obj: *mut c_void) -> *mut c_void;
        fn DeleteObject(obj: *mut c_void) -> i32;
    }

    extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Distance from point P to segment AB.
    fn dist_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let abx = bx - ax;
        let aby = by - ay;
        let apx = px - ax;
        let apy = py - ay;
        let denom = (abx * abx + aby * aby).max(1e-6);
        let t = ((apx * abx + apy * aby) / denom).clamp(0.0, 1.0);
        let cx = ax + abx * t;
        let cy = ay + aby * t;
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    }

    /// Signed distance to the rounded-triangle Skydive virtual cursor (matches reference crop).
    /// Calibrated so the exact outer dark tip of the pointer sits at `(0.0, 0.0)` (= `(HOT_X, HOT_Y)`).
    pub(crate) fn cursor_sdf(px: f32, py: f32, scale: f32) -> f32 {
        let x = px / scale;
        let y = py / scale;
        let r = 2.4_f32;
        // Shift vertex 0 to (r / sqrt(2), r / sqrt(2)) so subtracting rounding radius `r`
        // lands the exact pointer apex cleanly at (0.0, 0.0) with zero diagonal offset!
        let apex = r * std::f32::consts::FRAC_1_SQRT_2; // ~1.697
        let v = [
            (apex, apex),
            (apex + 18.0_f32, apex + 8.5_f32),
            (apex + 7.5_f32, apex + 19.0_f32),
        ];
        let d0 = dist_seg(x, y, v[0].0, v[0].1, v[1].0, v[1].1);
        let d1 = dist_seg(x, y, v[1].0, v[1].1, v[2].0, v[2].1);
        let d2 = dist_seg(x, y, v[2].0, v[2].1, v[0].0, v[0].1);
        let d = d0.min(d1).min(d2);

        let sign = |p: (f32, f32), a: (f32, f32), b: (f32, f32)| -> f32 {
            (p.0 - b.0) * (a.1 - b.1) - (a.0 - b.0) * (p.1 - b.1)
        };
        let s0 = sign((x, y), v[0], v[1]);
        let s1 = sign((x, y), v[1], v[2]);
        let s2 = sign((x, y), v[2], v[0]);
        let has_neg = s0 < 0.0 || s1 < 0.0 || s2 < 0.0;
        let has_pos = s0 > 0.0 || s1 > 0.0 || s2 > 0.0;
        let inside = !(has_neg && has_pos);
        let sd = if inside { -d } else { d };
        (sd - r) * scale
    }

    fn blend_pixel(dst: &mut u32, r: f32, g: f32, b: f32, a: f32) {
        if a <= 0.001 {
            return;
        }
        let a = a.clamp(0.0, 1.0);
        let old = *dst;
        let da = ((old >> 24) & 0xFF) as f32 / 255.0;
        let dr = ((old >> 16) & 0xFF) as f32 / 255.0;
        let dg = ((old >> 8) & 0xFF) as f32 / 255.0;
        let db = (old & 0xFF) as f32 / 255.0;
        // Premultiplied source-over.
        let oa = a + da * (1.0 - a);
        let or = (r * a + dr * (1.0 - a)).clamp(0.0, 1.0);
        let og = (g * a + dg * (1.0 - a)).clamp(0.0, 1.0);
        let ob = (b * a + db * (1.0 - a)).clamp(0.0, 1.0);
        *dst = (((oa * 255.0).round() as u32) << 24)
            | (((or * 255.0).round() as u32) << 16)
            | (((og * 255.0).round() as u32) << 8)
            | ((ob * 255.0).round() as u32);
    }

    fn render_frame(buf: &mut [u32], scale: f32, ripple_t: Option<f32>) {
        buf.fill(0);
        // Optional expanding click ripple centered at hotspot.
        if let Some(rt) = ripple_t {
            if (0.0..=1.0).contains(&rt) {
                let rad = 5.0 + 28.0 * (1.0 - (1.0 - rt).powi(3));
                let ring_a = (1.0 - rt) * 0.72;
                let fill_a = (1.0 - rt).powi(2) * 0.16;
                for y in 0..CANVAS {
                    for x in 0..CANVAS {
                        let dx = x as f32 - HOT_X;
                        let dy = y as f32 - HOT_Y;
                        let d = (dx * dx + dy * dy).sqrt();
                        if d < rad {
                            blend_pixel(&mut buf[y * CANVAS + x], 0.30, 0.78, 1.0, fill_a);
                        }
                        let edge = (d - rad).abs();
                        if edge < 2.2 {
                            let k = (1.0 - edge / 2.2) * ring_a;
                            blend_pixel(&mut buf[y * CANVAS + x], 0.78, 0.94, 1.0, k);
                        }
                    }
                }
            }
        }

        // Cursor body + white glowing outline + soft drop shadow.
        for y in 0..CANVAS {
            for x in 0..CANVAS {
                let lx = x as f32 - HOT_X;
                let ly = y as f32 - HOT_Y;

                // Soft dark drop shadow slightly down-right.
                let sd_sh = cursor_sdf(lx - 1.2, ly - 2.2, scale);
                if sd_sh < 5.5 {
                    let sh_a = ((5.5 - sd_sh) / 5.5).clamp(0.0, 1.0).powi(2) * 0.34;
                    blend_pixel(&mut buf[y * CANVAS + x], 0.02, 0.05, 0.12, sh_a);
                }

                // Soft glowing white halo around the cursor.
                let sd = cursor_sdf(lx, ly, scale);
                if sd < 4.5 && sd > 0.0 {
                    let glow = ((4.5 - sd) / 4.5).powi(2) * 0.42;
                    blend_pixel(&mut buf[y * CANVAS + x], 0.94, 0.98, 1.0, glow);
                }
                // Crisp 2.1 px white rim border.
                if sd < 2.3 {
                    let rim_a = (2.3 - sd).clamp(0.0, 1.0);
                    blend_pixel(&mut buf[y * CANVAS + x], 1.0, 1.0, 1.0, rim_a);
                }
                // Deep dark-navy/black interior fill.
                if sd < 0.35 {
                    let body_a = (0.35 - sd).clamp(0.0, 1.0);
                    let grad = ((lx + ly) / (32.0 * scale)).clamp(0.0, 1.0);
                    let r = 0.02 + 0.05 * grad;
                    let g = 0.06 + 0.09 * grad;
                    let b = 0.14 + 0.12 * grad;
                    blend_pixel(&mut buf[y * CANVAS + x], r, g, b, body_a);
                }
            }
        }
    }

    pub fn run_loop(rx: Receiver<CursorCmd>) {
        unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let cls_name = wide("SkyDeskVirtualCursorOverlay");
            let wc = WNDCLASSEXW {
                cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                instance: hinst,
                icon: ptr::null_mut(),
                cursor: ptr::null_mut(),
                bg: ptr::null_mut(),
                menu: ptr::null(),
                class_name: cls_name.as_ptr(),
                icon_sm: ptr::null_mut(),
            };
            RegisterClassExW(&wc);

            let title = wide("SkyDesk Cursor");
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                ex,
                cls_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                CANVAS as i32,
                CANVAS as i32,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }

            let screen_dc = GetDC(ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmi = BITMAPINFO {
                header: BITMAPINFOHEADER {
                    size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    width: CANVAS as i32,
                    height: -(CANVAS as i32), // top-down
                    planes: 1,
                    bit_count: 32,
                    compression: BI_RGB,
                    size_image: 0,
                    x_ppm: 0,
                    y_ppm: 0,
                    clr_used: 0,
                    clr_important: 0,
                },
                colors: [0],
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return;
            }
            let _old_obj = SelectObject(mem_dc, dib);
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, CANVAS * CANVAS);

            let mut cur_x: f64 = 500.0;
            let mut cur_y: f64 = 300.0;
            let mut visible = false;
            let mut anim_from = (cur_x, cur_y);
            let mut anim_to = (cur_x, cur_y);
            let mut anim_start = Instant::now();
            let mut anim_dur = Duration::ZERO;
            let mut click_at: Option<Instant> = None;
            let mut last_draw_visible = false;
            let mut hide_after: Option<Instant> = None;

            loop {
                let mut msg = std::mem::zeroed::<MSG>();
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        CursorCmd::MoveTo { x, y, px_per_sec } => {
                            if !visible {
                                cur_x = x as f64;
                                cur_y = y as f64;
                                visible = true;
                            }
                            anim_from = (cur_x, cur_y);
                            anim_to = (x as f64, y as f64);
                            let dx = anim_to.0 - anim_from.0;
                            let dy = anim_to.1 - anim_from.1;
                            let dist = (dx * dx + dy * dy).sqrt();
                            let dur_ns = crate::win::cursor_move_duration_ns(dist, px_per_sec);
                            anim_dur = Duration::from_nanos(dur_ns);
                            anim_start = Instant::now();
                            hide_after = Some(Instant::now() + anim_dur + Duration::from_secs(3));
                            if dur_ns == 0 {
                                cur_x = anim_to.0;
                                cur_y = anim_to.1;
                            }
                        }
                        CursorCmd::Click { x, y } => {
                            cur_x = x as f64;
                            cur_y = y as f64;
                            anim_to = (cur_x, cur_y);
                            anim_dur = Duration::ZERO;
                            visible = true;
                            click_at = Some(Instant::now());
                            hide_after = Some(Instant::now() + Duration::from_secs(3));
                        }
                        CursorCmd::Hide | CursorCmd::CancelAndHide => {
                            visible = false;
                            click_at = None;
                            hide_after = None;
                            anim_dur = Duration::ZERO;
                            ShowWindow(hwnd, SW_HIDE);
                            last_draw_visible = false;
                            // Drain any remaining queued commands on kill switch.
                            if matches!(cmd, CursorCmd::CancelAndHide) {
                                while rx.try_recv().is_ok() {}
                            }
                        }
                    }
                }

                if visible {
                    if let Some(t_hide) = hide_after {
                        if Instant::now() >= t_hide {
                            visible = false;
                            ShowWindow(hwnd, SW_HIDE);
                            last_draw_visible = false;
                        }
                    }
                }

                if visible {
                    if !anim_dur.is_zero() {
                        let el = anim_start.elapsed();
                        if el >= anim_dur {
                            cur_x = anim_to.0;
                            cur_y = anim_to.1;
                            anim_dur = Duration::ZERO;
                        } else {
                            let p = el.as_secs_f64() / anim_dur.as_secs_f64();
                            let e = crate::win::cursor_ease_exponential(p);
                            cur_x = anim_from.0 + (anim_to.0 - anim_from.0) * e;
                            cur_y = anim_from.1 + (anim_to.1 - anim_from.1) * e;
                        }
                    }

                    let mut scale = 1.0_f32;
                    let ripple = if let Some(ct) = click_at {
                        let sec = ct.elapsed().as_secs_f32();
                        if sec > 0.34 {
                            click_at = None;
                            None
                        } else {
                            if sec < 0.11 {
                                let k = sec / 0.11;
                                scale = 1.0 - 0.12 * (k * std::f32::consts::PI).sin();
                            }
                            Some(sec / 0.34)
                        }
                    } else {
                        None
                    };

                    render_frame(pixels, scale, ripple);
                    let dst = POINT {
                        x: cur_x.round() as i32 - HOT_X as i32,
                        y: cur_y.round() as i32 - HOT_Y as i32,
                    };
                    let sz = SIZE {
                        cx: CANVAS as i32,
                        cy: CANVAS as i32,
                    };
                    let src = POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        op: AC_SRC_OVER,
                        flags: 0,
                        alpha: 255,
                        format: AC_SRC_ALPHA,
                    };
                    UpdateLayeredWindow(hwnd, screen_dc, &dst, &sz, mem_dc, &src, 0, &blend, ULW_ALPHA);
                    if !last_draw_visible {
                        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST as HwndInsertAfter,
                            dst.x,
                            dst.y,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOSIZE,
                        );
                        last_draw_visible = true;
                    }
                    thread::sleep(Duration::from_millis(12));
                } else {
                    thread::sleep(Duration::from_millis(24));
                }
            }

            // Unreachable in normal exit; process cleans up layered window.
            #[allow(unreachable_code)]
            {
                SelectObject(mem_dc, _old_obj);
                DeleteObject(dib);
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::imp::cursor_sdf;

    #[test]
    fn cursor_apex_sits_at_exact_hotspot_origin() {
        assert!(cursor_sdf(0.0, 0.0, 1.0).abs() < 0.05, "pointer tip edge must lie squarely at (0,0)");
        assert!(cursor_sdf(4.0, 4.0, 1.0) < -1.0, "interior down-right of tip must be inside pointer");
        assert!(cursor_sdf(-1.5, -1.5, 1.0) > 1.5, "up-left of hotspot must be outside pointer");
    }
}
