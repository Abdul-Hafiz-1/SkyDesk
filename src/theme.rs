//! Light, airy palette and hand-painted pieces shared by the Skydive-style shell.
//! Recovered XAML colours live in MECHANICS.md; the light look follows the
//! reference pictures the person attached (blue sky gradient, frosted white
//! glass, six-lobed cyan blossom with a dark play mark, black stop button).
#![allow(dead_code)]

use egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use std::f32::consts::TAU;

pub const WHITE: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);

// Ink colours for text sitting on light / frosted panels.
pub const TEXT: Color32 = Color32::from_rgb(0x10, 0x23, 0x48);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x3A, 0x55, 0x84);
pub const TEXT_TERTIARY: Color32 = Color32::from_rgb(0x6E, 0x85, 0xAC);

// Accent and action colours (light dictionary equivalents of ComposerMaterial.xaml).
pub const ACCENT: Color32 = Color32::from_rgb(0x2D, 0x86, 0xF7);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x4B, 0x9B, 0xFF);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0x1B, 0x6F, 0xE0);
pub const ACTION_TEXT: Color32 = WHITE;

// Stop control: black circular face with a white rounded-square glyph, as in the
// attached reference crops (both the pill and the composer toolbar).
pub const STOP_FILL: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x12);
pub const STOP_HOVER: Color32 = Color32::from_rgb(0x23, 0x28, 0x34);
pub const STOP_PRESSED: Color32 = Color32::from_rgb(0x38, 0x3F, 0x4F);
pub const STOP_GLYPH: Color32 = WHITE;

pub const SELECTION: Color32 = Color32::from_rgb(0x2D, 0x86, 0xF7);
pub const OK_GREEN: Color32 = Color32::from_rgb(0x14, 0x8A, 0x55);
pub const WARN_AMBER: Color32 = Color32::from_rgb(0xB0, 0x69, 0x00);
pub const ERROR_RED: Color32 = Color32::from_rgb(0xC4, 0x3B, 0x46);

// Sky gradient used behind the brand lockup and floating orb.
pub const SKY_TOP: Color32 = Color32::from_rgb(0x6A, 0xD4, 0xFF);
pub const SKY_MID: Color32 = Color32::from_rgb(0x3F, 0x9C, 0xFA);
pub const SKY_BOTTOM: Color32 = Color32::from_rgb(0x4A, 0x74, 0xEA);

/// ComposerMaterial.xaml pigment gradient stops (resting blossom).
pub const PIGMENT: [Color32; 7] = [
    Color32::from_rgb(0xC8, 0xDE, 0xF1),
    Color32::from_rgb(0xA9, 0xCB, 0xE1),
    Color32::from_rgb(0x98, 0xBB, 0xD4),
    Color32::from_rgb(0x88, 0xA7, 0xCB),
    Color32::from_rgb(0x7A, 0x96, 0xC2),
    Color32::from_rgb(0x93, 0xAD, 0xD3),
    Color32::from_rgb(0xB4, 0xC6, 0xDE),
];

/// ComposerMaterial.xaml energy gradient stops (active blossom).
pub const ENERGY: [Color32; 7] = [
    Color32::from_rgb(0x9B, 0xE3, 0xFB),
    Color32::from_rgb(0x63, 0xD3, 0xFB),
    Color32::from_rgb(0x4E, 0xCA, 0xFB),
    Color32::from_rgb(0x37, 0xA7, 0xFB),
    Color32::from_rgb(0x26, 0x81, 0xF5),
    Color32::from_rgb(0x4B, 0x9E, 0xF8),
    Color32::from_rgb(0x81, 0xBC, 0xF8),
];

pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub fn white_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, a)
}

pub fn black_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, a)
}

/// Translucent deep-blue ink for hairlines, hovers and switches on light panels.
pub fn ink_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0x14, 0x3E, 0x86, a)
}

/// Soft blue shadow tint used beneath floating glass cards.
pub fn shadow_a(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0x1A, 0x50, 0xB4, a)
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

/// Rounded rectangle filled with a smooth top-to-bottom gradient, painted as
/// narrow horizontal slices whose ends follow the corner arcs.
pub fn paint_gradient_round_rect(painter: &Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let steps = 140;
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
        let col = if t < 0.45 {
            lerp_color(top, SKY_MID, t / 0.45)
        } else {
            lerp_color(SKY_MID, bottom, (t - 0.45) / 0.55)
        };
        let band = Rect::from_min_max(
            Pos2::new(rect.left() + inset, y0),
            Pos2::new(rect.right() - inset, y1),
        );
        painter.rect_filled(band, 0.0, col);
    }
}

/// Working-pill title shimmer: 2.4 s sweep plus 1.2 s rest, matching the 3.6 s
/// Leading / WorkingTitle / Trailing keyframe cycle from TaskPill.xaml.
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
    let cycle = time.rem_euclid(3.6);
    if cycle > 2.4 {
        return;
    }
    let u = cycle / 2.4;
    let band_w = (size.x * 0.36).max(44.0);
    let band_x = top_left.x - band_w + (size.x + band_w * 2.0) * u;
    let clip = Rect::from_min_max(
        Pos2::new(band_x, top_left.y - 2.0),
        Pos2::new(band_x + band_w, top_left.y + size.y + 2.0),
    );
    let clipped = painter.with_clip_rect(clip.intersect(painter.clip_rect()));
    clipped.text(top_left, Align2::LEFT_TOP, text, font, highlight);
}

/// Six-lobed blossom outline. `radius` is the radius of the lobe tips; valleys
/// sit at `1 - depth` of it. Points are ordered around the centre.
fn blossom_points(center: Pos2, radius: f32, depth: f32, rotation: f32, count: usize) -> Vec<Pos2> {
    let mut pts = Vec::with_capacity(count);
    for i in 0..count {
        let a = i as f32 / count as f32 * TAU + rotation;
        let lobes = (a * 6.0).cos();
        let rr = radius * (1.0 - depth + depth * lobes);
        pts.push(center + Vec2::new(a.cos() * rr, a.sin() * rr));
    }
    pts
}

fn blossom_shape(points: Vec<Pos2>, fill: Color32) -> egui::Shape {
    egui::Shape::convex_polygon(points, fill, Stroke::NONE)
}

/// Soft blue-to-violet blossom gradient as a function of 0 (top) to 1 (bottom),
/// blended with the recovered pigment stops when resting.
fn orb_gradient(t: f32, energy: f32) -> Color32 {
    const STOPS: [(f32, [u8; 3]); 6] = [
        (0.00, [0xC7, 0xF8, 0xFF]),
        (0.20, [0x6C, 0xDD, 0xFF]),
        (0.46, [0x2E, 0xB2, 0xFF]),
        (0.72, [0x24, 0x7E, 0xFC]),
        (0.90, [0x40, 0x68, 0xF4]),
        (1.00, [0x64, 0x6E, 0xEB]),
    ];
    let t = t.clamp(0.0, 1.0);
    let mut idx = 0;
    while idx + 1 < STOPS.len() && t > STOPS[idx + 1].0 {
        idx += 1;
    }
    let (t0, c0) = STOPS[idx];
    let (t1, c1) = STOPS[(idx + 1).min(STOPS.len() - 1)];
    let k = if (t1 - t0).abs() < 1e-4 { 0.0 } else { (t - t0) / (t1 - t0) };
    let mix = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * k.clamp(0.0, 1.0)).round() as u8 };
    let energy_col = Color32::from_rgb(mix(c0[0], c1[0]), mix(c0[1], c1[1]), mix(c0[2], c1[2]));
    // At rest the blossom leans toward the recovered pigment stops, but keeps a
    // cool sky-blue tint so it never looks grey.
    let rest_col = lerp_color(
        Color32::from_rgb(0xBC, 0xDD, 0xF6),
        Color32::from_rgb(0x7A, 0x9E, 0xD8),
        t,
    );
    lerp_color(rest_col, energy_col, 0.55 + 0.45 * energy.clamp(0.0, 1.0))
}

/// Rounded dark-navy triangle cursor/play mark centered inside the cloud blossom.
/// Uses clean stroke-joined edges so corners are silky smooth with zero protruding dots.
pub fn paint_play_glyph(painter: &Painter, center: Pos2, size: f32) {
    let tip = center + Vec2::new(size * 0.44, size * 0.02);
    let top = center + Vec2::new(-size * 0.30, -size * 0.42);
    let bot = center + Vec2::new(-size * 0.30, size * 0.42);
    let r = (size * 0.14).max(1.2);

    // Subtle soft shadow under the cursor mark.
    let sh = Vec2::new(size * 0.04, size * 0.09);
    let sh_pts = vec![top + sh, bot + sh, tip + sh];
    painter.add(egui::Shape::convex_polygon(sh_pts.clone(), rgba(6, 26, 68, 72), Stroke::new(r * 1.4, rgba(6, 26, 68, 72))));

    // Clean deep-navy cursor body with smooth rounded edges.
    let body = Color32::from_rgb(0x0B, 0x22, 0x48);
    let pts = vec![top, bot, tip];
    painter.add(egui::Shape::convex_polygon(pts, body, Stroke::new(r * 1.35, body)));

    // Subtle inner darker core + cool upper rim highlight for 3D depth.
    let inner_tip = center + Vec2::new(size * 0.30, size * 0.01);
    let inner_top = center + Vec2::new(-size * 0.22, -size * 0.29);
    let inner_bot = center + Vec2::new(-size * 0.22, size * 0.29);
    let core = Color32::from_rgb(0x07, 0x16, 0x33);
    painter.add(egui::Shape::convex_polygon(vec![inner_top, inner_bot, inner_tip], core, Stroke::new(r * 0.7, core)));
    painter.line_segment(
        [top + Vec2::new(r * 0.5, r * 0.2), tip + Vec2::new(-r * 0.4, -r * 0.15)],
        Stroke::new((size * 0.04).max(0.7), rgba(145, 215, 255, 115)),
    );
}

/// Paints a silky-smooth N-lobe scalloped cloud flower using overlapping circles
/// (avoids egui's `convex_polygon` artifacts on concave shapes completely!).
fn paint_cloud(painter: &Painter, center: Pos2, outer_r: f32, lobes: usize, rot: f32, color: Color32) {
    let lobe_dist = outer_r * 0.50;
    let lobe_r = outer_r * 0.50;
    painter.circle_filled(center, outer_r * 0.68, color);
    for i in 0..lobes {
        let a = rot + i as f32 * (TAU / lobes as f32);
        let pos = center + Vec2::new(a.cos() * lobe_dist, a.sin() * lobe_dist);
        painter.circle_filled(pos, lobe_r, color);
    }
}

/// Signature luminous 7-lobe scalloped cloud blossom with crisp glowing white rim
/// and dark rounded-triangle cursor inside (matching OpenAI Skydive's reference orb).
pub fn paint_orb(painter: &Painter, center: Pos2, diameter: f32, energy_amount: f32, time: f32) {
    let e = energy_amount.clamp(0.0, 1.0);
    let pulse = 1.0 + (0.022 * (time * 2.4).sin()) * (0.35 + 0.65 * e);
    let r = diameter * 0.5 * pulse;
    let rot = time * (0.045 + 0.08 * e) - 0.3;
    let lobes = 7;

    // Soft outer cyan/white bloom.
    let g = 0.50 + 0.50 * e;
    paint_cloud(painter, center, r * 1.36, lobes, rot, rgba(120, 210, 255, (18.0 * g) as u8));
    paint_cloud(painter, center, r * 1.22, lobes, rot, rgba(190, 240, 255, (38.0 * g) as u8));
    paint_cloud(painter, center, r * 1.12, lobes, rot, rgba(255, 255, 255, 115));

    // Crisp creamy-white scalloped rim (matches the iconic glowing border).
    paint_cloud(painter, center, r * 1.05, lobes, rot, Color32::from_rgb(0xF6, 0xFC, 0xFF));

    // Base rich cobalt/sky cloud fill.
    let base_col = lerp_color(Color32::from_rgb(0x78, 0xB8, 0xF5), Color32::from_rgb(0x28, 0x86, 0xFA), 0.55 + 0.45 * e);
    paint_cloud(painter, center, r * 0.94, lobes, rot, base_col);

    // Lower-right deep cobalt depth lobe.
    paint_cloud(
        painter,
        center + Vec2::new(r * 0.09, r * 0.14),
        r * 0.78,
        lobes,
        rot,
        rgba(0x22, 0x5E, 0xF2, (115.0 + 45.0 * e) as u8),
    );

    // Upper-left bright aqua-cyan luminous bloom.
    paint_cloud(
        painter,
        center + Vec2::new(-r * 0.12, -r * 0.15),
        r * 0.74,
        lobes,
        rot,
        rgba(0x88, 0xEC, 0xFF, (145.0 + 40.0 * e) as u8),
    );

    // Soft central translucent cushion behind the dark cursor.
    painter.circle_filled(center, r * 0.58, rgba(0xD8, 0xF7, 0xFF, 92));
    painter.circle_filled(center + Vec2::new(-r * 0.22, -r * 0.24), r * 0.22, rgba(255, 255, 255, 95));

    // Dark rounded-triangle play/cursor mark in the center.
    paint_play_glyph(painter, center + Vec2::new(r * 0.04, 0.0), diameter * 0.40);
}

/// Black circular stop control with a white rounded-square glyph.
pub fn paint_stop_button(painter: &Painter, center: Pos2, diameter: f32, hovered: bool, pressed: bool) {
    let fill = if pressed {
        STOP_PRESSED
    } else if hovered {
        STOP_HOVER
    } else {
        STOP_FILL
    };
    painter.circle_filled(center, diameter * 0.5, fill);
    let sq = diameter * 0.36;
    painter.rect_filled(Rect::from_center_size(center, Vec2::splat(sq)), (sq * 0.22).max(1.0), STOP_GLYPH);
}

pub fn paint_mic_glyph(painter: &Painter, center: Pos2, color: Color32, muted: bool) {
    // Capsule.
    let cap = Rect::from_center_size(center + Vec2::new(0.0, -2.3), Vec2::new(5.2, 8.4));
    painter.rect_stroke(cap, 3, Stroke::new(1.45_f32, color), egui::StrokeKind::Middle);
    painter.rect_filled(
        Rect::from_center_size(center + Vec2::new(0.0, -2.3), Vec2::new(2.4, 5.6)),
        2,
        color,
    );
    // Cradle arc as a polyline.
    let mut arc = Vec::new();
    for i in 0..=12 {
        let a = std::f32::consts::PI * (i as f32 / 12.0);
        arc.push(center + Vec2::new(-a.cos() * 5.1, 0.6 + a.sin() * 4.6));
    }
    painter.add(egui::Shape::line(arc, Stroke::new(1.45_f32, color)));
    painter.line_segment(
        [center + Vec2::new(0.0, 5.2), center + Vec2::new(0.0, 7.3)],
        Stroke::new(1.45_f32, color),
    );
    painter.line_segment(
        [center + Vec2::new(-2.8, 7.3), center + Vec2::new(2.8, 7.3)],
        Stroke::new(1.45_f32, color),
    );
    if muted {
        painter.line_segment(
            [center + Vec2::new(-6.2, -6.4), center + Vec2::new(6.2, 6.6)],
            Stroke::new(1.6_f32, color),
        );
    }
}

/// Four-bar voice meter: bars 1.5 x 16, radius 0.75, spacing 2.5, rest scaleY 0.1875.
pub fn paint_waveform(painter: &Painter, center: Pos2, time: f32, color: Color32, level: f32) {
    let bar_w = 1.5;
    let spacing = 2.5;
    let max_h = 16.0;
    let total_w = bar_w * 4.0 + spacing * 3.0;
    let x0 = center.x - total_w / 2.0 + bar_w / 2.0;
    let amp = 0.35 + 0.65 * level.clamp(0.0, 1.0);
    for i in 0..4 {
        let phase = time * 7.2 + i as f32 * 0.93;
        let wave = (phase.sin() * 0.5 + 0.5) * (phase * 0.61 + 1.3 + i as f32).sin().abs();
        let scale = (0.1875 + 0.8125 * wave * amp).clamp(0.1875, 1.0);
        let h = max_h * scale;
        let cx = x0 + i as f32 * (bar_w + spacing);
        let rect = Rect::from_center_size(Pos2::new(cx, center.y), Vec2::new(bar_w, h));
        painter.rect_filled(rect, 1, color);
    }
}

pub fn paint_spinner(painter: &Painter, center: Pos2, radius: f32, time: f32, color: Color32, thickness: f32) {
    let start = time * 4.2;
    let mut pts = Vec::new();
    for i in 0..=22 {
        let a = start + i as f32 / 22.0 * TAU * 0.72;
        pts.push(center + Vec2::new(a.cos() * radius, a.sin() * radius));
    }
    painter.add(egui::Shape::line(pts, Stroke::new(thickness, color)));
    painter.circle_stroke(center, radius, Stroke::new(thickness * 0.6, fade(color, 0.2)));
}

pub fn paint_pin(painter: &Painter, center: Pos2, color: Color32, pinned: bool) {
    if pinned {
        // Filled pin silhouette.
        let head = Rect::from_center_size(center + Vec2::new(0.0, -2.0), Vec2::new(8.0, 6.0));
        painter.rect_filled(head, 2, color);
        painter.line_segment(
            [center + Vec2::new(-3.6, 1.2), center + Vec2::new(3.6, 1.2)],
            Stroke::new(2.0_f32, color),
        );
        painter.line_segment(
            [center + Vec2::new(0.0, 1.2), center + Vec2::new(0.0, 6.0)],
            Stroke::new(1.6_f32, color),
        );
    } else {
        // Outlined pin.
        let head = Rect::from_center_size(center + Vec2::new(0.0, -2.2), Vec2::new(7.2, 5.4));
        painter.rect_stroke(head, 2, Stroke::new(1.3_f32, color), egui::StrokeKind::Middle);
        painter.line_segment(
            [center + Vec2::new(-3.4, 0.8), center + Vec2::new(3.4, 0.8)],
            Stroke::new(1.3_f32, color),
        );
        painter.line_segment(
            [center + Vec2::new(0.0, 0.8), center + Vec2::new(0.0, 5.8)],
            Stroke::new(1.3_f32, color),
        );
    }
}

pub fn paint_gear(painter: &Painter, center: Pos2, color: Color32) {
    painter.circle_stroke(center, 5.2, Stroke::new(1.35_f32, color));
    painter.circle_filled(center, 1.7, color);
    for i in 0..8 {
        let a = i as f32 * TAU / 8.0 + 0.2;
        let d = Vec2::new(a.cos(), a.sin());
        painter.line_segment([center + d * 5.4, center + d * 7.0], Stroke::new(1.5_f32, color));
    }
}

pub fn paint_close_x(painter: &Painter, center: Pos2, color: Color32) {
    let r = 4.2;
    painter.line_segment(
        [center + Vec2::new(-r, -r), center + Vec2::new(r, r)],
        Stroke::new(1.45_f32, color),
    );
    painter.line_segment(
        [center + Vec2::new(r, -r), center + Vec2::new(-r, r)],
        Stroke::new(1.45_f32, color),
    );
}

pub fn paint_minus(painter: &Painter, center: Pos2, color: Color32) {
    painter.line_segment(
        [center + Vec2::new(-4.4, 0.0), center + Vec2::new(4.4, 0.0)],
        Stroke::new(1.45_f32, color),
    );
}

pub fn paint_check(painter: &Painter, center: Pos2, color: Color32, size: f32) {
    let s = size * 0.5;
    let pts = vec![
        center + Vec2::new(-s, 0.0),
        center + Vec2::new(-s * 0.25, s * 0.72),
        center + Vec2::new(s, -s * 0.68),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.6_f32, color)));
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
