//! Centralized SkyDesk visual design system & state-driven orb animation controller.
//! Aesthetic: formal, airy, frosted-acrylic light desktop companion with restrained
//! blue & cyan accents, minimal borders, crisp hierarchy, and NO continuous spinning.
#![allow(dead_code)]

use egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use std::f32::consts::TAU;

// ---------------------------------------------------------------------------
// Core Palette (Light Frosted Acrylic + Optional Dark Slate)
// ---------------------------------------------------------------------------
pub const WHITE: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);

// Ink colours for light surfaces.
pub const TEXT: Color32 = Color32::from_rgb(0x0F, 0x1E, 0x3A);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x3E, 0x56, 0x7E);
pub const TEXT_TERTIARY: Color32 = Color32::from_rgb(0x74, 0x8A, 0xAD);

// Restrained blue / cyan accents matching the SkyDesk concept board.
pub const ACCENT: Color32 = Color32::from_rgb(0x1D, 0x84, 0xF5);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x3B, 0x98, 0xFF);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0x12, 0x6A, 0xD1);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xE3, 0xF0, 0xFD);
pub const CYAN_GLOW: Color32 = Color32::from_rgb(0x52, 0xCB, 0xFF);
pub const ACTION_TEXT: Color32 = WHITE;

// Surface tokens.
pub const SHELL_BG_TOP: Color32 = Color32::from_rgb(0xEE, 0xF5, 0xFD);
pub const SHELL_BG_BOT: Color32 = Color32::from_rgb(0xE2, 0xEE, 0xFA);
pub const SIDEBAR_BG: Color32 = Color32::from_rgb(0xE8, 0xF1, 0xFB);
pub const CONTENT_BG: Color32 = Color32::from_rgb(0xF8, 0xFB, 0xFF);
pub const CARD_BG: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const HAIRLINE: Color32 = Color32::from_rgb(0xD4, 0xE2, 0xF2);

// Dark-mode tokens.
pub const DARK_SHELL_TOP: Color32 = Color32::from_rgb(0x11, 0x18, 0x26);
pub const DARK_SHELL_BOT: Color32 = Color32::from_rgb(0x0B, 0x11, 0x1D);
pub const DARK_SIDEBAR: Color32 = Color32::from_rgb(0x14, 0x1D, 0x2E);
pub const DARK_CONTENT: Color32 = Color32::from_rgb(0x10, 0x17, 0x24);
pub const DARK_CARD: Color32 = Color32::from_rgb(0x18, 0x22, 0x34);
pub const DARK_TEXT: Color32 = Color32::from_rgb(0xEB, 0xF2, 0xFC);
pub const DARK_TEXT_SEC: Color32 = Color32::from_rgb(0x9C, 0xB0, 0xCE);
pub const DARK_HAIRLINE: Color32 = Color32::from_rgb(0x25, 0x33, 0x4A);

// Stop control: crisp dark circle with rounded white square glyph.
pub const STOP_FILL: Color32 = Color32::from_rgb(0x0D, 0x13, 0x1F);
pub const STOP_HOVER: Color32 = Color32::from_rgb(0x24, 0x2E, 0x42);
pub const STOP_PRESSED: Color32 = Color32::from_rgb(0x36, 0x42, 0x5A);
pub const STOP_GLYPH: Color32 = WHITE;

pub const SELECTION: Color32 = ACCENT;
pub const OK_GREEN: Color32 = Color32::from_rgb(0x12, 0x9B, 0x6C);
pub const WARN_AMBER: Color32 = Color32::from_rgb(0xC2, 0x7A, 0x0A);
pub const ERROR_RED: Color32 = Color32::from_rgb(0xD1, 0x3F, 0x4B);

// Legacy aliases preserved for existing callers.
pub const SKY_TOP: Color32 = Color32::from_rgb(0x6A, 0xD4, 0xFF);
pub const SKY_MID: Color32 = Color32::from_rgb(0x3F, 0x9C, 0xFA);
pub const SKY_BOTTOM: Color32 = Color32::from_rgb(0x4A, 0x74, 0xEA);

// ---------------------------------------------------------------------------
// State-Driven Orb Animation Controller (NO continuous spinning!)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbState {
    Idle,
    Listening,
    Understanding,
    Thinking,
    Observing,
    Navigating,
    Working,
    Verifying,
    Waiting,
    Recovering,
    Speaking,
    Success,
    Failed,
    Cancelled,
    Error,
}

impl OrbState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Ready",
            Self::Listening => "Listening",
            Self::Understanding => "Understanding",
            Self::Thinking => "Thinking",
            Self::Observing => "Observing",
            Self::Navigating => "Navigating",
            Self::Working => "Working",
            Self::Verifying => "Verifying",
            Self::Waiting => "Waiting",
            Self::Recovering => "Recovering",
            Self::Speaking => "Speaking",
            Self::Success => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Error => "Needs attention",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Listening
                | Self::Understanding
                | Self::Thinking
                | Self::Observing
                | Self::Navigating
                | Self::Working
                | Self::Verifying
                | Self::Waiting
                | Self::Recovering
                | Self::Speaking
        )
    }

    fn target_energy(self) -> f32 {
        match self {
            Self::Idle => 0.18,
            Self::Listening => 0.78,
            Self::Understanding => 0.65,
            Self::Thinking => 0.72,
            Self::Observing => 0.68,
            Self::Navigating => 0.80,
            Self::Working => 0.90,
            Self::Verifying => 0.76,
            Self::Waiting => 0.42,
            Self::Recovering => 0.74,
            Self::Speaking => 0.82,
            Self::Success => 0.70,
            Self::Failed | Self::Error => 0.55,
            Self::Cancelled => 0.35,
        }
    }

    fn target_tint(self) -> [f32; 3] {
        // RGB multiplier for subtle state tinting around the core sky-blue orb.
        match self {
            Self::Idle => [0.32, 0.68, 0.98],
            Self::Listening => [0.16, 0.75, 1.00],
            Self::Understanding => [0.24, 0.60, 0.98],
            Self::Thinking => [0.26, 0.58, 0.96],
            Self::Observing => [0.18, 0.72, 0.96],
            Self::Navigating => [0.15, 0.66, 0.98],
            Self::Working => [0.12, 0.56, 0.98],
            Self::Verifying => [0.14, 0.72, 0.82],
            Self::Waiting => [0.72, 0.64, 0.42],
            Self::Recovering => [0.84, 0.60, 0.24],
            Self::Speaking => [0.22, 0.80, 0.98],
            Self::Success => [0.11, 0.72, 0.58],
            Self::Failed | Self::Error => [0.82, 0.34, 0.38],
            Self::Cancelled => [0.56, 0.62, 0.72],
        }
    }
}

/// Centralized animation controller with smooth 250-450 ms transitions and
/// Windows reduced-motion awareness. Never spins continuously.
#[derive(Debug, Clone)]
pub struct OrbController {
    pub state: OrbState,
    pub energy: f32,
    pub tint: [f32; 3],
    pub state_elapsed: f32,
    pub audio_level: f32,
    /// True ONLY when `audio_level` comes from a fresh real microphone/TTS RMS measurement.
    pub has_real_audio: bool,
    pub reduced_motion: bool,
    last_t: f32,
}

impl Default for OrbController {
    fn default() -> Self {
        Self {
            state: OrbState::Idle,
            energy: OrbState::Idle.target_energy(),
            tint: OrbState::Idle.target_tint(),
            state_elapsed: 0.0,
            audio_level: 0.0,
            has_real_audio: false,
            reduced_motion: query_reduced_motion(),
            last_t: 0.0,
        }
    }
}

impl OrbController {
    pub fn set_state(&mut self, next: OrbState) {
        if self.state != next {
            self.state = next;
            self.state_elapsed = 0.0;
        }
    }

    pub fn update_real_audio(&mut self, t: f32, target: OrbState, real_audio: Option<f32>) {
        let dt = (t - self.last_t).clamp(0.0, 0.1);
        self.last_t = t;
        self.set_state(target);
        self.state_elapsed += dt;
        // ~320 ms exponential smoothing time constant for calm 250-450 ms transitions.
        let k = if self.reduced_motion { 1.0 } else { 1.0 - (-dt * 7.5).exp() };
        let te = target.target_energy();
        self.energy += (te - self.energy) * k;
        let tt = target.target_tint();
        for i in 0..3 {
            self.tint[i] += (tt[i] - self.tint[i]) * k;
        }
        match real_audio {
            Some(lvl) => {
                self.has_real_audio = true;
                let al = lvl.clamp(0.0, 1.0);
                self.audio_level += (al - self.audio_level) * (1.0 - (-dt * 14.0).exp());
            }
            None => {
                self.has_real_audio = false;
                self.audio_level += (0.0 - self.audio_level) * (1.0 - (-dt * 8.0).exp());
            }
        }
    }

    pub fn update(&mut self, t: f32, target: OrbState, audio_level: f32) {
        let sample = if audio_level > 0.0 { Some(audio_level) } else { None };
        self.update_real_audio(t, target, sample);
    }

    /// True only when ongoing animation requires continuous repaints.
    pub fn needs_repaint(&self) -> bool {
        if self.reduced_motion {
            return false;
        }
        match self.state {
            OrbState::Idle | OrbState::Waiting => false, // gentle/still — never wastes CPU
            OrbState::Success | OrbState::Error | OrbState::Failed | OrbState::Cancelled => self.state_elapsed < 1.1,
            _ => true,
        }
    }
}

/// Checks Windows system reduced-motion setting (`SPI_GETCLIENTAREAANIMATION`).
pub fn query_reduced_motion() -> bool {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn SystemParametersInfoW(action: u32, param: u32, pv: *mut std::ffi::c_void, win_ini: u32) -> i32;
        }
        const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
        let mut enabled: i32 = 1;
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                &mut enabled as *mut i32 as *mut std::ffi::c_void,
                0,
            )
        };
        ok != 0 && enabled == 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

// ---------------------------------------------------------------------------
// Colour & Font Helpers
// ---------------------------------------------------------------------------
pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub fn white_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, a)
}

pub fn black_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, a)
}

pub fn ink_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0x14, 0x3E, 0x86, a)
}

pub fn shadow_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0x16, 0x45, 0x99, a)
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

pub fn fade(c: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * alpha.clamp(0.0, 1.0)).round() as u8)
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn font_prop(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, semibold())
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn text_width(painter: &Painter, text: &str, font: FontId) -> f32 {
    painter.layout_no_wrap(text.to_string(), font, TEXT).size().x
}

/// Smooth vertical gradient rounded rectangle (used cleanly for light frosted shells).
pub fn paint_gradient_round_rect(painter: &Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let steps = 96;
    let h = rect.height() / steps as f32;
    for i in 0..steps {
        let y0 = rect.top() + i as f32 * h;
        let y1 = y0 + h + 0.6;
        let mid = (y0 + y1) * 0.5;
        let mut inset = 0.0_f32;
        if mid < rect.top() + r {
            let dy = (rect.top() + r - mid).clamp(0.0, r);
            inset = r - (r * r - dy * dy).max(0.0).sqrt();
        } else if mid > rect.bottom() - r {
            let dy = (mid - (rect.bottom() - r)).clamp(0.0, r);
            inset = r - (r * r - dy * dy).max(0.0).sqrt();
        }
        let t = ((mid - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        let col = lerp_color(top, bottom, t);
        let band = Rect::from_min_max(
            Pos2::new(rect.left() + inset, y0),
            Pos2::new(rect.right() - inset, y1),
        );
        painter.rect_filled(band, 0.0, col);
    }
}

/// Subtle shimmer text for active working labels (disabled under reduced motion).
pub fn paint_shimmer_text(
    painter: &Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    time: f32,
    base: Color32,
    highlight: Color32,
    active: bool,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font.clone(), base);
    let size = galley.size();
    let top_left = match align {
        Align2::CENTER_CENTER => pos - size / 2.0,
        Align2::LEFT_CENTER => Pos2::new(pos.x, pos.y - size.y / 2.0),
        Align2::RIGHT_CENTER => Pos2::new(pos.x - size.x, pos.y - size.y / 2.0),
        _ => pos,
    };
    painter.text(top_left, Align2::LEFT_TOP, text, font.clone(), base);
    if !active {
        return;
    }
    let cycle = time.rem_euclid(3.2);
    if cycle > 2.0 {
        return;
    }
    let u = cycle / 2.0;
    let band_w = (size.x * 0.34).max(38.0);
    let band_x = top_left.x - band_w + (size.x + band_w * 2.0) * u;
    let clip = Rect::from_min_max(
        Pos2::new(band_x, top_left.y - 2.0),
        Pos2::new(band_x + band_w, top_left.y + size.y + 2.0),
    );
    let clipped = painter.with_clip_rect(clip.intersect(painter.clip_rect()));
    clipped.text(top_left, Align2::LEFT_TOP, text, font, highlight);
}

// ---------------------------------------------------------------------------
// Silky-Smooth Translucent Cloud-Blossom Orb (Cached SDF Texture, NO spinning!)
// ---------------------------------------------------------------------------
static ORB_TEX: std::sync::OnceLock<egui::TextureHandle> = std::sync::OnceLock::new();

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Generates a crisp, refined 160x160 7-lobe translucent blue cloud-blossom
/// texture with restrained glow, clean silhouette, and layered inner depth
/// (no excessive bloom, no neon brightness, zero continuous spinning).
fn build_orb_texture(ctx: &egui::Context) -> egui::TextureHandle {
    const N: usize = 160;
    let mut pixels = vec![Color32::TRANSPARENT; N * N];
    let half = (N as f32) * 0.5;
    let rot = -0.35_f32;

    for y in 0..N {
        for x in 0..N {
            let nx = (x as f32 + 0.5 - half) / half; // -1..1
            let ny = (y as f32 + 0.5 - half) / half;
            let r = (nx * nx + ny * ny).sqrt();
            let a = ny.atan2(nx) - rot;

            // Clean, recognizable 7-lobe scalloped silhouette.
            let lobe = (a * 7.0).cos() * 0.5 + 0.5;
            let petal_r = 0.69 + 0.095 * lobe.powf(0.88);
            let sd = r - petal_r;

            // Restrained outer halo (tight & refined, NOT a big bright blob).
            let bloom_a = (1.0 - smoothstep(0.0, 0.12, sd)) * 0.14;
            let rim_band = (1.0 - smoothstep(0.0, 0.042, sd.abs())) * 0.72;
            let body_a = 1.0 - smoothstep(-0.018, 0.012, sd);

            if body_a <= 0.001 && bloom_a <= 0.001 {
                continue;
            }

            // Deeper, richer translucent sky-to-cobalt gradient layers for premium depth.
            let light_tl = (1.0 - smoothstep(0.0, 0.96, ((nx + 0.25).powi(2) + (ny + 0.28).powi(2)).sqrt())) * 0.88;
            let depth_br = (1.0 - smoothstep(0.0, 0.88, ((nx - 0.18).powi(2) + (ny - 0.20).powi(2)).sqrt())) * 0.82;
            let inner_core = (1.0 - smoothstep(0.0, 0.42, ((nx - 0.03).powi(2) + (ny - 0.04).powi(2)).sqrt())) * 0.50;
            let swirl = ((a * 3.0 + r * 4.5).sin() * 0.5 + 0.5) * smoothstep(0.08, 0.42, r) * (1.0 - smoothstep(0.45, 0.76, r));

            let mut cr = 0.20 + 0.36 * light_tl + 0.10 * swirl - 0.14 * depth_br - 0.12 * inner_core;
            let mut cg = 0.52 + 0.32 * light_tl + 0.08 * swirl - 0.20 * depth_br - 0.16 * inner_core;
            let mut cb = 0.92 + 0.08 * light_tl - 0.06 * depth_br;

            // Thin, crisp translucent white rim giving clean separation on light & dark wallpapers.
            let rim_mix = (rim_band * body_a).clamp(0.0, 1.0) * 0.46;
            cr = cr * (1.0 - rim_mix) + 0.96 * rim_mix;
            cg = cg * (1.0 - rim_mix) + 0.99 * rim_mix;
            cb = cb * (1.0 - rim_mix) + 1.00 * rim_mix;

            let out_a = (body_a * 0.94 + bloom_a * (1.0 - body_a)).clamp(0.0, 1.0);
            pixels[y * N + x] = Color32::from_rgba_unmultiplied(
                (cr.clamp(0.0, 1.0) * 255.0).round() as u8,
                (cg.clamp(0.0, 1.0) * 255.0).round() as u8,
                (cb.clamp(0.0, 1.0) * 255.0).round() as u8,
                (out_a * 255.0).round() as u8,
            );
        }
    }
    let img = egui::ColorImage { size: [N, N], pixels };
    ctx.load_texture("skydesk_orb_sdf_v2", img, egui::TextureOptions::LINEAR)
}

/// Renders the SkyDesk orb using our silky cached SDF blossom texture — calm, luminous,
/// state-driven, zero continuous rotation, and strict reduced-motion compliance.
pub fn paint_orb_controlled(painter: &Painter, center: Pos2, diameter: f32, ctrl: &OrbController, t: f32) {
    let rm = ctrl.reduced_motion;
    let st = ctrl.state;
    let se = ctrl.state_elapsed;

    let (float_y, scale, ring) = if rm {
        (0.0, 1.0, None)
    } else {
        match st {
            // Almost completely still in Ready (no continuous spinning or pulsing).
            OrbState::Idle => (0.0, 1.0, None),
            // Real microphone RMS when available; restrained calm breathing fallback when unavailable.
            OrbState::Listening => {
                let s = if ctrl.has_real_audio {
                    1.0 + 0.035 * ctrl.audio_level
                } else {
                    1.0 + 0.014 * ((t * 1.6).sin() * 0.5 + 0.5)
                };
                (0.0, s, None)
            }
            OrbState::Understanding => (0.0, 1.0 + 0.012 * (t * 1.6).sin(), None),
            OrbState::Thinking => (0.0, 1.0 + 0.011 * (t * 1.3).sin(), None),
            OrbState::Observing => (0.0, 1.0 + 0.010 * (t * 1.9).sin(), None),
            OrbState::Navigating => (0.0, 1.0 + 0.013 * (t * 2.0).cos(), None),
            OrbState::Working => (0.0, 1.0 + 0.014 * (t * 1.8).cos(), None),
            OrbState::Verifying => (0.0, 1.0 + 0.011 * (t * 2.1).sin(), None),
            OrbState::Waiting => (0.0, 1.0, None),
            OrbState::Recovering => (0.0, 1.0 + 0.012 * (t * 2.2).cos(), None),
            // Real TTS / playback RMS ONLY — never synthesize an imaginary waveform!
            OrbState::Speaking => {
                let s = if ctrl.has_real_audio {
                    1.0 + 0.035 * ctrl.audio_level
                } else {
                    1.0
                };
                (0.0, s, None)
            }
            OrbState::Success => {
                let p = (se / 0.80).clamp(0.0, 1.0);
                let rg = if p < 1.0 { Some((p, rgba(0x12, 0x9B, 0x6C, ((1.0 - p) * 95.0) as u8))) } else { None };
                (0.0, 1.0 + 0.028 * (p * std::f32::consts::PI).sin(), rg)
            }
            OrbState::Error | OrbState::Failed => {
                let p = (se / 0.65).clamp(0.0, 1.0);
                let rg = if p < 1.0 { Some((p, rgba(0xD1, 0x3F, 0x4B, ((1.0 - p) * 85.0) as u8))) } else { None };
                (0.0, 1.0 + 0.016 * (p * std::f32::consts::PI).sin(), rg)
            }
            OrbState::Cancelled => (0.0, 1.0, None),
        }
    };

    let c = center + Vec2::new(0.0, float_y);
    let draw_d = diameter * crate::hud::OrbMetrics::COMPACT.bloom_factor * scale;
    if let Some((p, col)) = ring {
        painter.circle_stroke(c, diameter * 0.44 * (1.06 + p * 0.34), Stroke::new(1.5_f32 * (1.0 - p * 0.4), col));
    }

    let tex = ORB_TEX.get_or_init(|| build_orb_texture(painter.ctx()));
    // Subtle state tint keeping Idle/Listening/Understanding/Working/Speaking luminous blue-cyan,
    // Success calm mint-emerald, Error muted coral (never harsh or flat!).
    let tint = match st {
        OrbState::Idle => Color32::from_rgba_unmultiplied(245, 250, 255, 240),
        OrbState::Listening => Color32::from_rgba_unmultiplied(220, 248, 255, 255),
        OrbState::Understanding => Color32::from_rgba_unmultiplied(225, 238, 255, 255),
        OrbState::Thinking => Color32::from_rgba_unmultiplied(218, 232, 255, 255),
        OrbState::Observing => Color32::from_rgba_unmultiplied(208, 244, 255, 255),
        OrbState::Navigating => Color32::from_rgba_unmultiplied(212, 240, 255, 255),
        OrbState::Working => Color32::from_rgba_unmultiplied(210, 236, 255, 255),
        OrbState::Verifying => Color32::from_rgba_unmultiplied(195, 246, 242, 255),
        OrbState::Waiting => Color32::from_rgba_unmultiplied(248, 242, 224, 245),
        OrbState::Recovering => Color32::from_rgba_unmultiplied(255, 226, 178, 250),
        OrbState::Speaking => Color32::from_rgba_unmultiplied(220, 252, 255, 255),
        OrbState::Success => Color32::from_rgba_unmultiplied(150, 245, 215, 250),
        OrbState::Error | OrbState::Failed => Color32::from_rgba_unmultiplied(255, 175, 180, 245),
        OrbState::Cancelled => Color32::from_rgba_unmultiplied(220, 228, 238, 225),
    };
    let rect = Rect::from_center_size(c, Vec2::splat(draw_d));
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.image(tex.id(), rect, uv, tint);
}

/// Compatibility shim for existing callers passing only `(energy, time)`.
pub fn paint_orb(painter: &Painter, center: Pos2, diameter: f32, energy_amount: f32, time: f32) {
    let st = if energy_amount > 0.85 {
        OrbState::Working
    } else if energy_amount > 0.65 {
        OrbState::Listening
    } else {
        OrbState::Idle
    };
    let ctrl = OrbController {
        state: st,
        energy: energy_amount,
        tint: st.target_tint(),
        state_elapsed: 0.5,
        audio_level: 0.0,
        has_real_audio: false,
        reduced_motion: false,
        last_t: time,
    };
    paint_orb_controlled(painter, center, diameter, &ctrl, time);
}

/// Minimal inline working ring (for active activity timeline steps ONLY — NOT on the orb!).
pub fn paint_step_ring(painter: &Painter, center: Pos2, radius: f32, time: f32, color: Color32) {
    painter.circle_stroke(center, radius, Stroke::new(1.8_f32, fade(color, 0.22)));
    let start = time * 3.8;
    let mut pts = Vec::with_capacity(18);
    for i in 0..=16 {
        let a = start + i as f32 / 16.0 * TAU * 0.62;
        pts.push(center + Vec2::new(a.cos() * radius, a.sin() * radius));
    }
    painter.add(egui::Shape::line(pts, Stroke::new(2.0_f32, color)));
}

// ---------------------------------------------------------------------------
// Clean Vector UI Icons (matching SkyDesk concept board)
// ---------------------------------------------------------------------------
pub fn paint_stop_button(painter: &Painter, center: Pos2, diameter: f32, hovered: bool, pressed: bool) {
    let fill = if pressed { STOP_PRESSED } else if hovered { STOP_HOVER } else { STOP_FILL };
    painter.circle_filled(center, diameter * 0.5, fill);
    let sq = diameter * 0.34;
    painter.rect_filled(Rect::from_center_size(center, Vec2::splat(sq)), (sq * 0.22).max(1.0), STOP_GLYPH);
}

pub fn paint_home_icon(painter: &Painter, c: Pos2, color: Color32) {
    let s = 5.6;
    let roof = vec![
        c + Vec2::new(-s, 0.2),
        c + Vec2::new(0.0, -s * 0.86),
        c + Vec2::new(s, 0.2),
    ];
    painter.add(egui::Shape::line(roof, Stroke::new(1.45_f32, color)));
    let body = vec![
        c + Vec2::new(-s * 0.72, -0.5),
        c + Vec2::new(-s * 0.72, s * 0.82),
        c + Vec2::new(s * 0.72, s * 0.82),
        c + Vec2::new(s * 0.72, -0.5),
    ];
    painter.add(egui::Shape::line(body, Stroke::new(1.4_f32, color)));
}

pub fn paint_info_icon(painter: &Painter, c: Pos2, color: Color32) {
    painter.circle_stroke(c, 5.8, Stroke::new(1.35_f32, color));
    painter.circle_filled(c + Vec2::new(0.0, -2.5), 0.9, color);
    painter.line_segment([c + Vec2::new(0.0, -0.3), c + Vec2::new(0.0, 3.1)], Stroke::new(1.45_f32, color));
}

pub fn paint_shield_icon(painter: &Painter, c: Pos2, color: Color32) {
    let pts = vec![
        c + Vec2::new(0.0, -5.8),
        c + Vec2::new(4.8, -3.6),
        c + Vec2::new(4.2, 1.8),
        c + Vec2::new(0.0, 5.8),
        c + Vec2::new(-4.2, 1.8),
        c + Vec2::new(-4.8, -3.6),
        c + Vec2::new(0.0, -5.8),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.35_f32, color)));
}

pub fn paint_paperclip_icon(painter: &Painter, c: Pos2, color: Color32) {
    let pts = vec![
        c + Vec2::new(-2.8, 3.4),
        c + Vec2::new(2.6, -2.0),
        c + Vec2::new(3.6, -3.4),
        c + Vec2::new(2.4, -4.6),
        c + Vec2::new(1.0, -3.6),
        c + Vec2::new(-4.2, 1.6),
        c + Vec2::new(-4.8, 3.6),
        c + Vec2::new(-3.0, 5.0),
        c + Vec2::new(-1.0, 4.4),
        c + Vec2::new(4.0, -0.6),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.35_f32, color)));
}

pub fn paint_monitor_icon(painter: &Painter, c: Pos2, color: Color32) {
    let scr = Rect::from_center_size(c + Vec2::new(0.0, -1.2), Vec2::new(11.5, 7.6));
    painter.rect_stroke(scr, 1.6, Stroke::new(1.35_f32, color), egui::StrokeKind::Middle);
    painter.line_segment([c + Vec2::new(0.0, 2.7), c + Vec2::new(0.0, 5.0)], Stroke::new(1.35_f32, color));
    painter.line_segment([c + Vec2::new(-3.2, 5.0), c + Vec2::new(3.2, 5.0)], Stroke::new(1.35_f32, color));
}

pub fn paint_send_icon(painter: &Painter, c: Pos2, color: Color32) {
    let pts = vec![
        c + Vec2::new(-2.4, -4.2),
        c + Vec2::new(3.0, 0.0),
        c + Vec2::new(-2.4, 4.2),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(2.0_f32, color)));
}

pub fn paint_mic_glyph(painter: &Painter, center: Pos2, color: Color32, muted: bool) {
    let cap = Rect::from_center_size(center + Vec2::new(0.0, -2.3), Vec2::new(5.2, 8.4));
    painter.rect_stroke(cap, 3, Stroke::new(1.45_f32, color), egui::StrokeKind::Middle);
    painter.rect_filled(Rect::from_center_size(center + Vec2::new(0.0, -2.3), Vec2::new(2.4, 5.6)), 2, color);
    let mut arc = Vec::new();
    for i in 0..=12 {
        let a = std::f32::consts::PI * (i as f32 / 12.0);
        arc.push(center + Vec2::new(-a.cos() * 5.1, 0.6 + a.sin() * 4.6));
    }
    painter.add(egui::Shape::line(arc, Stroke::new(1.45_f32, color)));
    painter.line_segment([center + Vec2::new(0.0, 5.2), center + Vec2::new(0.0, 7.3)], Stroke::new(1.45_f32, color));
    painter.line_segment([center + Vec2::new(-2.8, 7.3), center + Vec2::new(2.8, 7.3)], Stroke::new(1.45_f32, color));
    if muted {
        painter.line_segment([center + Vec2::new(-6.2, -6.4), center + Vec2::new(6.2, 6.6)], Stroke::new(1.6_f32, color));
    }
}

pub fn paint_waveform(painter: &Painter, center: Pos2, time: f32, color: Color32, level: f32) {
    let bar_w = 1.8;
    let spacing = 2.6;
    let max_h = 15.0;
    let total_w = bar_w * 4.0 + spacing * 3.0;
    let x0 = center.x - total_w / 2.0 + bar_w / 2.0;
    let amp = 0.35 + 0.65 * level.clamp(0.0, 1.0);
    for i in 0..4 {
        let phase = time * 6.4 + i as f32 * 0.93;
        let wave = (phase.sin() * 0.5 + 0.5) * (phase * 0.61 + 1.3 + i as f32).sin().abs();
        let scale = (0.20 + 0.80 * wave * amp).clamp(0.20, 1.0);
        let h = max_h * scale;
        let cx = x0 + i as f32 * (bar_w + spacing);
        let rect = Rect::from_center_size(Pos2::new(cx, center.y), Vec2::new(bar_w, h));
        painter.rect_filled(rect, 1, color);
    }
}

pub fn paint_spinner(painter: &Painter, center: Pos2, radius: f32, time: f32, color: Color32, thickness: f32) {
    paint_step_ring(painter, center, radius, time, color);
    let _ = thickness;
}

pub fn paint_pin(painter: &Painter, center: Pos2, color: Color32, pinned: bool) {
    if pinned {
        let head = Rect::from_center_size(center + Vec2::new(0.0, -2.0), Vec2::new(8.0, 6.0));
        painter.rect_filled(head, 2, color);
        painter.line_segment([center + Vec2::new(-3.6, 1.2), center + Vec2::new(3.6, 1.2)], Stroke::new(2.0_f32, color));
        painter.line_segment([center + Vec2::new(0.0, 1.2), center + Vec2::new(0.0, 6.0)], Stroke::new(1.6_f32, color));
    } else {
        let head = Rect::from_center_size(center + Vec2::new(0.0, -2.2), Vec2::new(7.2, 5.4));
        painter.rect_stroke(head, 2, Stroke::new(1.3_f32, color), egui::StrokeKind::Middle);
        painter.line_segment([center + Vec2::new(-3.4, 0.8), center + Vec2::new(3.4, 0.8)], Stroke::new(1.3_f32, color));
        painter.line_segment([center + Vec2::new(0.0, 0.8), center + Vec2::new(0.0, 5.8)], Stroke::new(1.3_f32, color));
    }
}

pub fn paint_gear(painter: &Painter, center: Pos2, color: Color32) {
    painter.circle_stroke(center, 4.9, Stroke::new(1.35_f32, color));
    painter.circle_filled(center, 1.6, color);
    for i in 0..8 {
        let a = i as f32 * TAU / 8.0 + 0.2;
        let d = Vec2::new(a.cos(), a.sin());
        painter.line_segment([center + d * 5.0, center + d * 6.5], Stroke::new(1.4_f32, color));
    }
}

pub fn paint_close_x(painter: &Painter, center: Pos2, color: Color32) {
    let r = 4.2;
    painter.line_segment([center + Vec2::new(-r, -r), center + Vec2::new(r, r)], Stroke::new(1.4_f32, color));
    painter.line_segment([center + Vec2::new(r, -r), center + Vec2::new(-r, r)], Stroke::new(1.4_f32, color));
}

pub fn paint_minus(painter: &Painter, center: Pos2, color: Color32) {
    painter.line_segment([center + Vec2::new(-4.4, 0.0), center + Vec2::new(4.4, 0.0)], Stroke::new(1.4_f32, color));
}

pub fn paint_check(painter: &Painter, center: Pos2, color: Color32, size: f32) {
    let s = size * 0.5;
    let pts = vec![
        center + Vec2::new(-s, 0.0),
        center + Vec2::new(-s * 0.25, s * 0.72),
        center + Vec2::new(s, -s * 0.68),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.7_f32, color)));
}

pub fn paint_chevron_down(painter: &Painter, center: Pos2, color: Color32, size: f32) {
    let s = size * 0.5;
    let pts = vec![
        center + Vec2::new(-s, -s * 0.42),
        center + Vec2::new(0.0, s * 0.5),
        center + Vec2::new(s, -s * 0.42),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.35_f32, color)));
}

pub fn paint_dot(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    painter.circle_filled(center, radius, color);
}

pub fn paint_rounded_focus(painter: &Painter, rect: Rect, radius: u8, color: Color32) {
    painter.rect_stroke(rect, radius, Stroke::new(1.4_f32, color), egui::StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orb_controller_labels_transitions_and_reduced_motion() {
        assert_eq!(OrbState::Idle.label(), "Ready");
        assert_eq!(OrbState::Listening.label(), "Listening");
        assert_eq!(OrbState::Understanding.label(), "Understanding");
        assert_eq!(OrbState::Working.label(), "Working");
        assert_eq!(OrbState::Speaking.label(), "Speaking");
        assert_eq!(OrbState::Success.label(), "Completed");
        assert_eq!(OrbState::Error.label(), "Needs attention");

        let mut c = OrbController { reduced_motion: false, ..Default::default() };
        assert!(!c.needs_repaint(), "idle should not spin continuously");
        c.update(0.1, OrbState::Working, 0.0);
        assert!(c.needs_repaint());
        let e1 = c.energy;
        c.update(0.2, OrbState::Working, 0.0);
        assert!(c.energy > e1, "energy smoothly eases toward working target");

        // Error warning pulse stops after brief duration (never flashes continuously)
        c.update(0.3, OrbState::Error, 0.0);
        assert!(c.needs_repaint());
        c.state_elapsed = 2.0;
        assert!(!c.needs_repaint());

        // Reduced motion snaps instantaneously and disables continuous repaint loops
        c.reduced_motion = true;
        c.update(0.4, OrbState::Listening, 0.5);
        assert!(!c.needs_repaint());
    }
}
