//! Centralized Floating HUD presentation model, design tokens, audio-level rules,
//! non-overlapping layout calculator, and cached multi-line message wrapping.
//!
//! Ownership contract:
//! - Runtime owns execution state (`working`, task completion, cancellation, task errors).
//! - Voice pipeline owns microphone state (`listening`, `understanding`, real mic RMS).
//! - TTS / Live playback owns speaking state (`speaking`, real playback RMS).
//! - `HudPresentation` combines those authoritative sources into display state.
//! - The renderer never invents execution state, audio levels, or completion flags.

#![allow(dead_code)]

use crate::task_state::ExecutionStage;
use crate::theme::OrbState;
use egui::{Align, Color32, FontId, Galley, Pos2, Rect, TextFormat, Vec2};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Auto-expiration windows keeping stale UI states from masquerading as active work.
pub const COMPLETED_HOLD: Duration = Duration::from_millis(2600);
pub const ERROR_HOLD: Duration = Duration::from_secs(10);
pub const UNDERSTANDING_STALE: Duration = Duration::from_secs(6);
pub const SPEAKING_STALE: Duration = Duration::from_secs(5);
pub const CANCELLED_HOLD: Duration = Duration::from_millis(1600);
pub const AUDIO_LEVEL_STALE: Duration = Duration::from_millis(450);

/// Default message lifetimes by source (None = persists until dismissed/replaced).
pub const RUNTIME_MSG_TTL: Duration = Duration::from_secs(4);
pub const CAPTION_MSG_TTL: Duration = Duration::from_secs(6);
pub const ERROR_MSG_TTL: Duration = Duration::from_secs(12);
pub const SYSTEM_MSG_TTL: Duration = Duration::from_secs(8);

// ---------------------------------------------------------------------------
// Centralized Orb & Floating HUD Design Tokens
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbMetrics {
    /// Core visual silhouette diameter in logical points.
    pub base_diameter: f32,
    /// Texture draw multiplier covering the subtle outer glow halo (matches `build_orb_texture`).
    pub bloom_factor: f32,
    /// Maximum state-animation scale multiplier (Listening / Speaking peak).
    pub max_scale: f32,
    /// Subtle vertical floating amplitude in Idle (logical points).
    pub max_float_y: f32,
}

impl OrbMetrics {
    pub const COMPACT: Self = Self {
        base_diameter: 44.0,
        bloom_factor: 1.14,
        max_scale: 1.035,
        max_float_y: 0.75,
    };

    pub const INLINE: Self = Self {
        base_diameter: 34.0,
        bloom_factor: 1.14,
        max_scale: 1.03,
        max_float_y: 0.5,
    };

    /// Rendered texture square size at rest (`scale = 1.0`).
    pub fn rendered_diameter(self) -> f32 {
        self.base_diameter * self.bloom_factor
    }

    /// Maximum rendered texture square size across all animation states.
    pub fn max_rendered_diameter(self) -> f32 {
        self.base_diameter * self.bloom_factor * self.max_scale
    }

    /// Physical pixel footprint `(base_px, rendered_px)` at a given DPI scale.
    pub fn physical_size(self, dpi_scale: f32) -> (f32, f32) {
        let s = dpi_scale.max(0.5);
        (self.base_diameter * s, self.rendered_diameter() * s)
    }

    /// Bounding box containing the orb silhouette & bloom at a given center.
    pub fn bounds_at(self, center: Pos2) -> Rect {
        Rect::from_center_size(center, Vec2::splat(self.max_rendered_diameter()))
    }

    /// Tight interactive hit area (matches visible orb, excludes outer halo).
    pub fn hit_rect_at(self, center: Pos2) -> Rect {
        Rect::from_center_size(center, Vec2::splat(self.base_diameter + 4.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudTokens {
    pub orb: OrbMetrics,
    pub outer_pad_x: f32,
    pub top_pad: f32,
    pub bottom_pad: f32,
    pub badge_h: f32,
    pub badge_gap: f32,
    /// Clear gap between the orb base bottom edge and the top of the status pill.
    pub orb_pill_gap: f32,
    pub pill_h: f32,
    pub pill_h_sub: f32,
    pub pill_min_w: f32,
    pub pill_max_w: f32,
    pub pill_msg_gap: f32,
    pub msg_pad_x: f32,
    pub msg_pad_y: f32,
    pub msg_min_w: f32,
    pub msg_max_w: f32,
    pub msg_font_size: f32,
    pub msg_max_lines: usize,
    pub msg_expanded_max_lines: usize,
    pub msg_controls_h: f32,
    pub min_window_w: f32,
    pub max_window_w: f32,
    pub min_window_h: f32,
    pub max_window_h: f32,
}

impl HudTokens {
    pub const COMPACT: Self = Self {
        orb: OrbMetrics::COMPACT,
        outer_pad_x: 12.0,
        top_pad: 8.0,
        bottom_pad: 13.0,
        badge_h: 16.0,
        badge_gap: 6.0,
        orb_pill_gap: 4.0,
        pill_h: 26.0,
        pill_h_sub: 36.0,
        pill_min_w: 84.0,
        pill_max_w: 280.0,
        pill_msg_gap: 8.0,
        msg_pad_x: 14.0,
        msg_pad_y: 8.0,
        msg_min_w: 112.0,
        msg_max_w: 396.0,
        msg_font_size: 11.2,
        msg_max_lines: 3,
        msg_expanded_max_lines: 8,
        msg_controls_h: 18.0,
        min_window_w: 240.0,
        max_window_w: 440.0,
        min_window_h: 104.0,
        max_window_h: 320.0,
    };
}

// ---------------------------------------------------------------------------
// Message Ownership Model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageSource {
    Runtime,
    Voice,
    Tts,
    UserCaption,
    Error,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessagePriority {
    Low = 0,
    Normal = 1,
    High = 2,
    Critical = 3,
}

#[derive(Debug, Clone)]
pub struct HudMessage {
    pub text: String,
    pub sender: String,
    pub source: MessageSource,
    pub priority: MessagePriority,
    pub created_at: Instant,
    pub expires_at: Option<Instant>,
    pub dismissible: bool,
    pub expanded: bool,
}

impl HudMessage {
    pub fn new(
        text: impl Into<String>,
        sender: impl Into<String>,
        source: MessageSource,
        priority: MessagePriority,
        ttl: Option<Duration>,
        dismissible: bool,
        now: Instant,
    ) -> Self {
        Self {
            text: text.into().trim().to_string(),
            sender: sender.into(),
            source,
            priority,
            created_at: now,
            expires_at: ttl.map(|d| now + d),
            dismissible,
            expanded: false,
        }
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|exp| now >= exp)
    }

    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.expires_at.map(|exp| exp.saturating_duration_since(now))
    }
}

/// Manages active HUD message with strict priority, timestamping, and stale cleanup.
#[derive(Debug, Clone, Default)]
pub struct HudMessageSlot {
    pub current: Option<HudMessage>,
}

impl HudMessageSlot {
    pub fn set(&mut self, next: HudMessage, now: Instant) {
        self.expire(now);
        if next.text.is_empty() {
            return;
        }
        let replace = match &self.current {
            None => true,
            Some(cur) => {
                // Allow same source to update freely; higher/equal priority replaces;
                // lower priority never overwrites an unexpired higher-priority message.
                cur.source == next.source || next.priority >= cur.priority
            }
        };
        if replace {
            self.current = Some(next);
        }
    }

    pub fn expire(&mut self, now: Instant) {
        if self.current.as_ref().is_some_and(|m| m.is_expired(now)) {
            self.current = None;
        }
    }

    pub fn clear_source(&mut self, source: MessageSource) {
        if self.current.as_ref().is_some_and(|m| m.source == source) {
            self.current = None;
        }
    }

    pub fn clear_active_transient(&mut self) {
        if let Some(m) = &self.current {
            if matches!(m.source, MessageSource::Voice | MessageSource::Tts | MessageSource::Runtime) {
                self.current = None;
            }
        }
    }

    pub fn dismiss(&mut self) {
        self.current = None;
    }

    pub fn toggle_expanded(&mut self) {
        if let Some(m) = self.current.as_mut() {
            m.expanded = !m.expanded;
        }
    }

    pub fn get(&self, now: Instant) -> Option<&HudMessage> {
        self.current.as_ref().filter(|m| !m.is_expired(now))
    }
}

// ---------------------------------------------------------------------------
// Real Audio Level Tracker (NO fake sine waves!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct AudioLevelSample {
    pub level: f32,
    pub updated_at: Option<Instant>,
}

impl AudioLevelSample {
    pub fn record(&mut self, raw: f32, now: Instant) {
        let clamped = raw.clamp(0.0, 1.0);
        // Fast attack, smooth release so real speech feels natural without jitter.
        let alpha = if clamped > self.level { 0.55 } else { 0.25 };
        self.level = self.level + (clamped - self.level) * alpha;
        self.updated_at = Some(now);
    }

    pub fn clear(&mut self) {
        self.level = 0.0;
        self.updated_at = None;
    }

    /// Returns `Some(0.0..=1.0)` ONLY when a fresh real sample exists within `AUDIO_LEVEL_STALE`.
    pub fn fresh(&self, now: Instant) -> Option<f32> {
        let ts = self.updated_at?;
        if now.saturating_duration_since(ts) <= AUDIO_LEVEL_STALE {
            Some(self.level.clamp(0.0, 1.0))
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Centralized HudPresentation (derived from authoritative runtime/voice/TTS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct HudInputs {
    pub now: Instant,
    pub runtime_working: bool,
    pub active_task_title: Option<String>,
    pub last_completed_at: Option<Instant>,
    pub last_cancelled_at: Option<Instant>,
    pub last_error_at: Option<Instant>,
    pub voice_starting: bool,
    pub voice_listening: bool,
    pub voice_unavailable: bool,
    pub live_in_active: bool,
    pub live_in_updated_at: Option<Instant>,
    pub live_out_active: bool,
    pub live_out_updated_at: Option<Instant>,
    pub live_state_speaking: bool,
    pub tts_enabled: bool,
    pub local_tts_speaking: bool,
    pub screen_live_active: bool,
    pub mic_rms: Option<f32>,
    pub tts_rms: Option<f32>,
    pub authoritative_stage: Option<ExecutionStage>,
    pub authoritative_detail: Option<String>,
    pub authoritative_updated_at: Option<Instant>,
    pub shot_override: Option<OrbState>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HudPresentation {
    pub state: OrbState,
    pub label: &'static str,
    pub sub_label: Option<String>,
    pub message: Option<String>,
    pub message_sender: String,
    pub message_source: Option<MessageSource>,
    pub message_priority: Option<MessagePriority>,
    pub message_dismissible: bool,
    pub message_expanded: bool,
    pub show_stop: bool,
    pub show_working_ring: bool,
    pub show_screen_live: bool,
    pub task_completed: bool,
    /// Real mic RMS (0..=1) when Listening and a live sample is available; None = gentle breathing fallback.
    pub mic_audio_level: Option<f32>,
    /// Real playback RMS (0..=1) when Speaking and a live sample is available; None = static/no fake wave.
    pub tts_audio_level: Option<f32>,
    /// Optional duration until a transient state or message expires and requires one wakeup repaint.
    pub next_expiry: Option<Duration>,
}

impl HudPresentation {
    pub fn compute(inputs: &HudInputs, msg_slot: &HudMessageSlot) -> Self {
        let now = inputs.now;
        let msg = msg_slot.get(now);

        let understanding_fresh = inputs.live_in_active
            && inputs
                .live_in_updated_at
                .map(|ts| now.saturating_duration_since(ts) < UNDERSTANDING_STALE)
                .unwrap_or(false);

        let live_out_fresh = inputs.live_out_active
            && inputs
                .live_out_updated_at
                .map(|ts| now.saturating_duration_since(ts) < SPEAKING_STALE)
                .unwrap_or(false);

        let speaking = inputs.live_state_speaking
            || live_out_fresh
            || (inputs.tts_enabled && inputs.local_tts_speaking);

        let cancelled_recent = inputs
            .last_cancelled_at
            .map(|ts| now.saturating_duration_since(ts) < CANCELLED_HOLD)
            .unwrap_or(false);

        let error_recent = inputs
            .last_error_at
            .map(|ts| now.saturating_duration_since(ts) < ERROR_HOLD)
            .unwrap_or(false);

        let completed_recent = !cancelled_recent
            && inputs
                .last_completed_at
                .map(|ts| now.saturating_duration_since(ts) < COMPLETED_HOLD)
                .unwrap_or(false);

        let auth_stage = inputs.authoritative_stage.unwrap_or(ExecutionStage::Idle);
        let auth_active = auth_stage.is_executing();
        let auth_terminal_fresh = auth_stage.is_terminal()
            && inputs
                .authoritative_updated_at
                .map(|ts| {
                    let hold = match auth_stage {
                        ExecutionStage::Cancelled => CANCELLED_HOLD,
                        ExecutionStage::Failed => ERROR_HOLD,
                        ExecutionStage::Completed => COMPLETED_HOLD,
                        _ => Duration::ZERO,
                    };
                    now.saturating_duration_since(ts) < hold
                })
                .unwrap_or(false);

        let state = if let Some(ov) = inputs.shot_override {
            ov
        } else if auth_active {
            // Authoritative execution pipeline ALWAYS wins so pill accurately reflects
            // Understanding / Thinking / Observing / Navigating / Working / Verifying / Waiting / Recovering!
            auth_stage.to_orb_state()
        } else if inputs.runtime_working {
            OrbState::Working
        } else if speaking {
            OrbState::Speaking
        } else if understanding_fresh {
            OrbState::Understanding
        } else if inputs.voice_listening || inputs.voice_starting {
            OrbState::Listening
        } else if auth_terminal_fresh {
            auth_stage.to_orb_state()
        } else if error_recent {
            OrbState::Error
        } else if completed_recent {
            OrbState::Success
        } else {
            OrbState::Idle
        };

        let show_stop = matches!(
            state,
            OrbState::Listening | OrbState::Understanding | OrbState::Speaking | OrbState::Waiting
        );
        let show_working_ring = matches!(
            state,
            OrbState::Thinking
                | OrbState::Observing
                | OrbState::Navigating
                | OrbState::Working
                | OrbState::Verifying
                | OrbState::Recovering
        );
        let sub_label = if show_working_ring || state == OrbState::Waiting {
            if msg.is_none() {
                inputs
                    .authoritative_detail
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| inputs.active_task_title.clone())
            } else {
                None
            }
        } else {
            None
        };

        // Real audio levels ONLY for matching state; never invent waveforms!
        let mic_audio_level = if state == OrbState::Listening {
            inputs.mic_rms.map(|v| v.clamp(0.0, 1.0))
        } else {
            None
        };
        let tts_audio_level = if state == OrbState::Speaking {
            inputs.tts_rms.map(|v| v.clamp(0.0, 1.0))
        } else {
            None
        };

        // Compute the earliest wakeup duration needed for automatic expiration.
        let mut next_expiry: Option<Duration> = None;
        let mut push_exp = |d: Duration| {
            next_expiry = Some(match next_expiry {
                Some(cur) => cur.min(d),
                None => d,
            });
        };
        if state == OrbState::Success {
            if let Some(ts) = inputs.last_completed_at {
                let el = now.saturating_duration_since(ts);
                if el < COMPLETED_HOLD {
                    push_exp(COMPLETED_HOLD - el);
                }
            }
        }
        if state == OrbState::Error {
            if let Some(ts) = inputs.last_error_at {
                let el = now.saturating_duration_since(ts);
                if el < ERROR_HOLD {
                    push_exp(ERROR_HOLD - el);
                }
            }
        }
        if state == OrbState::Understanding {
            if let Some(ts) = inputs.live_in_updated_at {
                let el = now.saturating_duration_since(ts);
                if el < UNDERSTANDING_STALE {
                    push_exp(UNDERSTANDING_STALE - el);
                }
            }
        }
        if live_out_fresh && !inputs.live_state_speaking {
            if let Some(ts) = inputs.live_out_updated_at {
                let el = now.saturating_duration_since(ts);
                if el < SPEAKING_STALE {
                    push_exp(SPEAKING_STALE - el);
                }
            }
        }
        if auth_terminal_fresh {
            if let Some(ts) = inputs.authoritative_updated_at {
                let hold = match auth_stage {
                    ExecutionStage::Cancelled => CANCELLED_HOLD,
                    ExecutionStage::Failed => ERROR_HOLD,
                    ExecutionStage::Completed => COMPLETED_HOLD,
                    _ => Duration::ZERO,
                };
                let el = now.saturating_duration_since(ts);
                if el < hold {
                    push_exp(hold - el);
                }
            }
        }
        if let Some(m) = msg {
            if let Some(rem) = m.remaining(now) {
                push_exp(rem);
            }
        }

        Self {
            state,
            label: state.label(),
            sub_label,
            message: msg.map(|m| m.text.clone()),
            message_sender: msg.map(|m| m.sender.clone()).unwrap_or_default(),
            message_source: msg.map(|m| m.source),
            message_priority: msg.map(|m| m.priority),
            message_dismissible: msg.map(|m| m.dismissible).unwrap_or(false),
            message_expanded: msg.map(|m| m.expanded).unwrap_or(false),
            show_stop,
            show_working_ring,
            show_screen_live: inputs.screen_live_active,
            task_completed: state == OrbState::Success,
            mic_audio_level,
            tts_audio_level,
            next_expiry,
        }
    }

    /// True if continuous animation frames are needed right now (false when Idle & settled!).
    pub fn wants_animation_frames(&self, reduced_motion: bool) -> bool {
        if reduced_motion {
            return false;
        }
        matches!(
            self.state,
            OrbState::Listening
                | OrbState::Understanding
                | OrbState::Thinking
                | OrbState::Observing
                | OrbState::Navigating
                | OrbState::Working
                | OrbState::Verifying
                | OrbState::Recovering
                | OrbState::Speaking
        )
    }
}

// ---------------------------------------------------------------------------
// Centralized Non-Overlapping Compact Layout Calculator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct HudLayout {
    pub window_size: Vec2,
    pub badge_rect: Option<Rect>,
    pub orb_center: Pos2,
    /// Full rendered texture bounds (including bloom & max animation scale).
    pub orb_bounds: Rect,
    /// Core interactive hit rectangle for clicking/dragging the orb.
    pub orb_hit_rect: Rect,
    pub pill_rect: Rect,
    pub stop_rect: Option<Rect>,
    pub message_rect: Option<Rect>,
    pub expand_rect: Option<Rect>,
    pub dismiss_rect: Option<Rect>,
}

impl HudLayout {
    /// Computes all floating HUD rects and dynamic content-aware window size,
    /// guaranteed non-overlapping and clamped to `work_area_logical`.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        tokens: HudTokens,
        pres: &HudPresentation,
        measured_pill_content_w: f32,
        measured_msg_size: Option<Vec2>,
        show_expand_toggle: bool,
        show_dismiss: bool,
        work_area_logical: (f32, f32),
    ) -> Self {
        let max_w = tokens.max_window_w.min((work_area_logical.0 - 24.0).max(tokens.min_window_w));
        let max_h = tokens.max_window_h.min((work_area_logical.1 - 24.0).max(tokens.min_window_h));

        let has_right_slot = pres.show_stop || pres.show_working_ring;
        let pill_pad_x = 14.0;
        let right_slot = if has_right_slot { 24.0 } else { 0.0 };
        let pill_w = (pill_pad_x + measured_pill_content_w + right_slot + pill_pad_x - if has_right_slot { 5.0 } else { 0.0 })
            .clamp(tokens.pill_min_w, tokens.pill_max_w.min(max_w - tokens.outer_pad_x * 2.0));
        let pill_h = if pres.sub_label.is_some() {
            tokens.pill_h_sub
        } else {
            tokens.pill_h
        };

        let controls_row_h = if show_expand_toggle {
            tokens.msg_controls_h
        } else {
            0.0
        };
        let inline_dismiss_pad = if show_dismiss && !show_expand_toggle {
            22.0
        } else {
            0.0
        };

        let msg_dims = measured_msg_size.map(|sz| {
            let cap_w = (sz.x + tokens.msg_pad_x * 2.0 + inline_dismiss_pad)
                .clamp(tokens.msg_min_w, (max_w - tokens.outer_pad_x * 2.0).max(tokens.msg_min_w));
            let cap_h = (sz.y + tokens.msg_pad_y * 2.0 + controls_row_h).max(28.0);
            Vec2::new(cap_w, cap_h)
        });

        // Dynamic width fits widest active tier cleanly without inflating empty space.
        let orb_w = tokens.orb.max_rendered_diameter();
        let needed_w = orb_w
            .max(pill_w)
            .max(msg_dims.map(|d| d.x).unwrap_or(0.0))
            + tokens.outer_pad_x * 2.0;
        let win_w = needed_w.clamp(tokens.min_window_w, max_w);

        let mut y = tokens.top_pad;
        let cx = win_w * 0.5;

        let badge_rect = if pres.show_screen_live {
            let r = Rect::from_center_size(Pos2::new(cx, y + tokens.badge_h * 0.5), Vec2::new(92.0, tokens.badge_h));
            y += tokens.badge_h + tokens.badge_gap;
            Some(r)
        } else {
            None
        };

        // Allocate orb vertical slot based on full base+bloom margin so nothing clips at top.
        let orb_half_visual = tokens.orb.max_rendered_diameter() * 0.5;
        let orb_center = Pos2::new(cx, y + orb_half_visual);
        let orb_bounds = tokens.orb.bounds_at(orb_center);
        let orb_hit_rect = tokens.orb.hit_rect_at(orb_center);

        // Status pill sits cleanly below the orb core silhouette with zero text/halo clipping.
        let pill_top = orb_center.y + tokens.orb.base_diameter * 0.5 + tokens.orb_pill_gap;
        let pill_rect = Rect::from_min_size(Pos2::new(cx - pill_w * 0.5, pill_top), Vec2::new(pill_w, pill_h));
        let stop_rect = if has_right_slot {
            Some(Rect::from_center_size(
                Pos2::new(pill_rect.right() - 14.0, pill_rect.center().y),
                Vec2::splat(20.0),
            ))
        } else {
            None
        };

        y = pill_rect.bottom();

        let (message_rect, expand_rect, dismiss_rect) = if let Some(d) = msg_dims {
            let msg_top = y + tokens.pill_msg_gap;
            let mr = Rect::from_min_size(Pos2::new(cx - d.x * 0.5, msg_top), d);
            let er = if show_expand_toggle {
                Some(Rect::from_min_size(
                    Pos2::new(mr.left() + 10.0, mr.bottom() - tokens.msg_controls_h),
                    Vec2::new(58.0, tokens.msg_controls_h - 2.0),
                ))
            } else {
                None
            };
            let dr = if show_dismiss {
                let dy = if show_expand_toggle {
                    mr.bottom() - tokens.msg_controls_h * 0.5 - 1.0
                } else {
                    mr.center().y
                };
                Some(Rect::from_center_size(
                    Pos2::new(mr.right() - 14.0, dy),
                    Vec2::splat(16.0),
                ))
            } else {
                None
            };
            y = mr.bottom();
            (Some(mr), er, dr)
        } else {
            (None, None, None)
        };

        let win_h = (y + tokens.bottom_pad).clamp(tokens.min_window_h, max_h);
        Self {
            window_size: Vec2::new(win_w, win_h),
            badge_rect,
            orb_center,
            orb_bounds,
            orb_hit_rect,
            pill_rect,
            stop_rect,
            message_rect,
            expand_rect,
            dismiss_rect,
        }
    }
}

// ---------------------------------------------------------------------------
// Cached Word-Wrapping Message Layout (up to 3 lines collapsed, expandable)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    text: String,
    max_width_bits: u32,
    font_size_bits: u32,
    color_rgba: [u8; 4],
    max_lines: usize,
}

#[derive(Default)]
pub struct MessageLayoutCache {
    key: Option<CacheKey>,
    pub galley: Option<Arc<Galley>>,
    pub total_lines: usize,
    pub is_clipped_to_limit: bool,
}

impl MessageLayoutCache {
    /// Layouts `text` with true word wrapping (and safe breaking for long unbroken paths/URLs),
    /// reusing the cached `Galley` whenever inputs haven't changed.
    pub fn layout(
        &mut self,
        painter: &egui::Painter,
        text: &str,
        font: FontId,
        color: Color32,
        max_width: f32,
        max_lines: usize,
    ) -> (Arc<Galley>, usize, bool) {
        let key = CacheKey {
            text: text.to_string(),
            max_width_bits: max_width.to_bits(),
            font_size_bits: font.size.to_bits(),
            color_rgba: [color.r(), color.g(), color.b(), color.a()],
            max_lines,
        };
        if self.key.as_ref() == Some(&key) {
            if let Some(g) = &self.galley {
                return (g.clone(), self.total_lines, self.is_clipped_to_limit);
            }
        }

        // First measure full wrapped line count so we know whether to display "More".
        let mut full_job = egui::text::LayoutJob::default();
        full_job.wrap.max_width = max_width;
        full_job.wrap.break_anywhere = false;
        full_job.halign = Align::Center;
        full_job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
        let full_galley = painter.layout_job(full_job);
        let total_lines = full_galley.rows.len().max(1);
        let is_clipped = total_lines > max_lines;

        let galley = if is_clipped {
            let mut clamped_job = egui::text::LayoutJob::default();
            clamped_job.wrap.max_width = max_width;
            clamped_job.wrap.break_anywhere = false;
            clamped_job.wrap.max_rows = max_lines;
            clamped_job.wrap.overflow_character = Some('…');
            clamped_job.halign = Align::Center;
            clamped_job.append(
                text,
                0.0,
                TextFormat {
                    font_id: font,
                    color,
                    ..Default::default()
                },
            );
            painter.layout_job(clamped_job)
        } else {
            full_galley
        };

        self.key = Some(key);
        self.galley = Some(galley.clone());
        self.total_lines = total_lines;
        self.is_clipped_to_limit = is_clipped;
        (galley, total_lines, is_clipped)
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.galley = None;
        self.total_lines = 0;
        self.is_clipped_to_limit = false;
    }
}

/// Pure word-wrapping estimator for unit tests (handles Unicode char widths & unbroken paths).
pub fn estimate_wrapped_lines(text: &str, max_chars_per_line: usize) -> Vec<String> {
    let limit = max_chars_per_line.max(4);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        let mut cur_len = 0usize;
        for token in para.split_whitespace() {
            let tok_len = token.chars().count();
            if tok_len > limit {
                if !cur.is_empty() {
                    lines.push(std::mem::take(&mut cur));
                    cur_len = 0;
                }
                let chars: Vec<char> = token.chars().collect();
                for chunk in chars.chunks(limit) {
                    let s: String = chunk.iter().collect();
                    lines.push(s);
                }
                continue;
            }
            if cur.is_empty() {
                cur.push_str(token);
                cur_len = tok_len;
            } else if cur_len + 1 + tok_len <= limit {
                cur.push(' ');
                cur.push_str(token);
                cur_len += 1 + tok_len;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur.push_str(token);
                cur_len = tok_len;
            }
        }
        if !cur.is_empty() || para.is_empty() {
            lines.push(cur);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

// ---------------------------------------------------------------------------
// Acceptance Tests (All 12 Floating HUD Root-Cause Verification Scenarios)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn base_inputs(now: Instant) -> HudInputs {
        HudInputs {
            now,
            runtime_working: false,
            active_task_title: None,
            last_completed_at: None,
            last_cancelled_at: None,
            last_error_at: None,
            voice_starting: false,
            voice_listening: false,
            voice_unavailable: false,
            live_in_active: false,
            live_in_updated_at: None,
            live_out_active: false,
            live_out_updated_at: None,
            live_state_speaking: false,
            tts_enabled: false,
            local_tts_speaking: false,
            screen_live_active: false,
            mic_rms: None,
            tts_rms: None,
            authoritative_stage: None,
            authoritative_detail: None,
            authoritative_updated_at: None,
            shot_override: None,
        }
    }

    #[test]
    fn t01_state_transition_lifecycle_and_auto_expiry() {
        let t0 = Instant::now();
        let slot = HudMessageSlot::default();

        // Ready
        let p = HudPresentation::compute(&base_inputs(t0), &slot);
        assert_eq!(p.state, OrbState::Idle);
        assert_eq!(p.label, "Ready");
        assert!(!p.show_stop);
        assert!(!p.wants_animation_frames(false));

        // Listening
        let mut inp = base_inputs(t0);
        inp.voice_listening = true;
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Listening);

        // Understanding
        inp.live_in_active = true;
        inp.live_in_updated_at = Some(t0);
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Understanding);

        // Working
        inp.runtime_working = true;
        inp.active_task_title = Some("Opening OBS Studio".into());
        let pw = HudPresentation::compute(&inp, &slot);
        assert_eq!(pw.state, OrbState::Working);
        assert!(pw.show_working_ring);
        assert!(!pw.show_stop);

        // Speaking (live output active, runtime finished)
        inp.runtime_working = false;
        inp.live_state_speaking = true;
        let ps = HudPresentation::compute(&inp, &slot);
        assert_eq!(ps.state, OrbState::Speaking);
        assert!(ps.show_stop);

        // Completed auto-expires back to Ready after COMPLETED_HOLD
        let mut done = base_inputs(t0);
        done.last_completed_at = Some(t0);
        let pc = HudPresentation::compute(&done, &slot);
        assert_eq!(pc.state, OrbState::Success);
        assert!(pc.task_completed);
        assert!(pc.next_expiry.is_some());

        done.now = t0 + COMPLETED_HOLD + Duration::from_millis(10);
        let pi = HudPresentation::compute(&done, &slot);
        assert_eq!(pi.state, OrbState::Idle);
        assert!(!pi.task_completed);
        assert_eq!(pi.next_expiry, None);
    }

    #[test]
    fn t02_tts_disabled_never_forces_speaking_state() {
        let t0 = Instant::now();
        let slot = HudMessageSlot::default();
        let mut inp = base_inputs(t0);
        inp.tts_enabled = false;
        inp.local_tts_speaking = true;
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Idle);

        inp.tts_enabled = true;
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Speaking);
    }

    #[test]
    fn t03_message_ownership_priority_and_expiration() {
        let t0 = Instant::now();
        let mut slot = HudMessageSlot::default();

        // High-priority error cannot be overwritten by low-priority runtime info
        slot.set(
            HudMessage::new("Disk full", "Error", MessageSource::Error, MessagePriority::Critical, Some(ERROR_MSG_TTL), true, t0),
            t0,
        );
        slot.set(
            HudMessage::new("Idle tip", "SkyDesk", MessageSource::Runtime, MessagePriority::Low, Some(RUNTIME_MSG_TTL), false, t0),
            t0,
        );
        assert_eq!(slot.get(t0).unwrap().text, "Disk full");

        // Expires cleanly after TTL
        let t_after = t0 + ERROR_MSG_TTL + Duration::from_millis(1);
        assert!(slot.get(t_after).is_none());

        // Messages NEVER mutate execution state (e.g. "Working..." text while runtime is idle)
        slot.set(
            HudMessage::new("Working on step 3...", "Screen Message", MessageSource::UserCaption, MessagePriority::Normal, Some(CAPTION_MSG_TTL), true, t_after),
            t_after,
        );
        let p = HudPresentation::compute(&base_inputs(t_after), &slot);
        assert_eq!(p.state, OrbState::Idle, "stale/caption message must never fake Working state");
        assert_eq!(p.message.as_deref(), Some("Working on step 3..."));
    }

    #[test]
    fn t04_stale_transcripts_do_not_trap_orb() {
        let t0 = Instant::now();
        let slot = HudMessageSlot::default();
        let mut inp = base_inputs(t0 + UNDERSTANDING_STALE + Duration::from_secs(1));
        inp.live_in_active = true;
        inp.live_in_updated_at = Some(t0);
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Idle);

        inp.live_out_active = true;
        inp.live_out_updated_at = Some(t0);
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Idle);
    }

    #[test]
    fn t05_stop_visibility_matches_state() {
        let t0 = Instant::now();
        let slot = HudMessageSlot::default();
        for (state, expect_stop, expect_ring) in [
            (OrbState::Idle, false, false),
            (OrbState::Listening, true, false),
            (OrbState::Understanding, true, false),
            (OrbState::Thinking, false, true),
            (OrbState::Observing, false, true),
            (OrbState::Navigating, false, true),
            (OrbState::Working, false, true),
            (OrbState::Verifying, false, true),
            (OrbState::Waiting, true, false),
            (OrbState::Recovering, false, true),
            (OrbState::Speaking, true, false),
            (OrbState::Success, false, false),
            (OrbState::Failed, false, false),
            (OrbState::Cancelled, false, false),
            (OrbState::Error, false, false),
        ] {
            let mut inp = base_inputs(t0);
            inp.shot_override = Some(state);
            let p = HudPresentation::compute(&inp, &slot);
            assert_eq!(p.show_stop, expect_stop, "stop visibility mismatch for {state:?}");
            assert_eq!(p.show_working_ring, expect_ring, "ring visibility mismatch for {state:?}");
        }
    }

    #[test]
    fn t06_wrapping_handles_short_medium_long_path_punctuation_unicode() {
        let short = estimate_wrapped_lines("Done.", 42);
        assert_eq!(short, vec!["Done."]);

        let medium = estimate_wrapped_lines("Opening the My Photos folder for you.", 42);
        assert_eq!(medium.len(), 1);

        let long = estimate_wrapped_lines(
            "I am opening the My Photos folder for you, positioning it cleanly on the left half of your primary display, and verifying visibility.",
            42,
        );
        assert!(long.len() >= 3);
        assert!(long.iter().all(|l| l.chars().count() <= 42));

        let path = estimate_wrapped_lines(
            r"C:\Users\Administrator\Documents\VeryLongProjectFolderName\SubDirectory\ReleaseBuilds\skydesk.exe",
            36,
        );
        assert!(path.len() >= 3);
        assert!(path.iter().all(|l| l.chars().count() <= 36));

        let punct = estimate_wrapped_lines("Wait — check: \"Save\", then press Ctrl+S; okay?", 28);
        assert!(punct.iter().all(|l| l.chars().count() <= 28));

        let uni = estimate_wrapped_lines("完了しました — café naïve résumé 日本語テスト 🚀", 20);
        assert!(uni.len() >= 2);
        assert!(uni.iter().all(|l| l.chars().count() <= 20));
    }

    #[test]
    fn t07_orb_bounds_proportional_across_dpi_scales() {
        let m = OrbMetrics::COMPACT;
        let ratio = m.rendered_diameter() / m.base_diameter;
        assert!((ratio - m.bloom_factor).abs() < 1e-4);
        assert!(m.max_rendered_diameter() >= m.rendered_diameter());
        assert!(m.base_diameter <= 48.0, "orb should remain compact and refined");

        for dpi in [1.0_f32, 1.25, 1.5, 2.0] {
            let (base_px, rend_px) = m.physical_size(dpi);
            assert!((base_px - m.base_diameter * dpi).abs() < 0.01);
            assert!((rend_px / base_px - m.bloom_factor).abs() < 1e-4);
        }
    }

    #[test]
    fn t08_real_audio_levels_expire_and_never_fabricate() {
        let t0 = Instant::now();
        let mut s = AudioLevelSample::default();
        assert_eq!(s.fresh(t0), None, "no signal before any real audio arrives");

        s.record(0.65, t0);
        let lvl = s.fresh(t0 + Duration::from_millis(100)).unwrap();
        assert!(lvl > 0.0 && lvl <= 1.0);
        assert_eq!(s.fresh(t0 + AUDIO_LEVEL_STALE + Duration::from_millis(10)), None);

        // Input level never leaks into Speaking; output level never leaks into Listening.
        let slot = HudMessageSlot::default();
        let mut inp = base_inputs(t0);
        inp.voice_listening = true;
        inp.tts_rms = Some(0.9);
        let p = HudPresentation::compute(&inp, &slot);
        assert_eq!(p.mic_audio_level, None);
        assert_eq!(p.tts_audio_level, None);
    }

    #[test]
    fn t09_cancellation_and_error_recovery_and_consecutive_tasks() {
        let t0 = Instant::now();
        let mut slot = HudMessageSlot::default();

        // Cancel during Listening -> Idle immediately
        let mut inp = base_inputs(t0);
        inp.voice_listening = false;
        inp.last_cancelled_at = Some(t0);
        inp.last_completed_at = Some(t0);
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Idle);

        // Error -> recovers cleanly when next task starts
        inp.last_error_at = Some(t0);
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Error);
        inp.runtime_working = true;
        assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Working);

        // Consecutive task completion transitions cleanly back to Idle
        let mut t2 = base_inputs(t0 + Duration::from_secs(12));
        t2.last_error_at = Some(t0); // expired
        t2.last_completed_at = Some(t0 + Duration::from_secs(12));
        slot.clear_active_transient();
        assert_eq!(HudPresentation::compute(&t2, &slot).state, OrbState::Success);
    }

    #[test]
    fn t10_layout_never_overlaps_and_grows_dynamically() {
        let t0 = Instant::now();
        let mut slot = HudMessageSlot::default();
        let inp = base_inputs(t0);
        let pres_idle = HudPresentation::compute(&inp, &slot);
        let l_idle = HudLayout::compute(HudTokens::COMPACT, &pres_idle, 44.0, None, false, false, (1280.0, 720.0));
        assert!(l_idle.message_rect.is_none());
        assert!(l_idle.pill_rect.top() >= l_idle.orb_center.y + HudTokens::COMPACT.orb.base_diameter * 0.5);

        // Add a 3-line message and screen-live badge
        slot.set(
            HudMessage::new("A much longer message wrapped over three lines cleanly.", "SkyDesk", MessageSource::Runtime, MessagePriority::Normal, Some(RUNTIME_MSG_TTL), true, t0),
            t0,
        );
        let mut inp2 = base_inputs(t0);
        inp2.screen_live_active = true;
        inp2.voice_listening = true;
        let pres_msg = HudPresentation::compute(&inp2, &slot);
        let l_msg = HudLayout::compute(HudTokens::COMPACT, &pres_msg, 72.0, Some(Vec2::new(340.0, 46.0)), true, true, (1280.0, 720.0));

        assert!(l_msg.window_size.y > l_idle.window_size.y, "window height must grow for badge + 3-line message");
        assert!(l_msg.window_size.x > l_idle.window_size.x, "window width must grow for wider message");
        assert!(!l_msg.badge_rect.unwrap().intersects(l_msg.orb_bounds));
        assert!(!l_msg.pill_rect.intersects(l_msg.message_rect.unwrap()));
        assert!(l_msg.message_rect.unwrap().bottom() <= l_msg.window_size.y);
        assert!(l_msg.expand_rect.is_some());
        assert!(l_msg.dismiss_rect.is_some());
    }

    #[test]
    fn t11_layout_clamps_to_small_work_area() {
        let t0 = Instant::now();
        let slot = HudMessageSlot::default();
        let pres = HudPresentation::compute(&base_inputs(t0), &slot);
        let l = HudLayout::compute(HudTokens::COMPACT, &pres, 240.0, Some(Vec2::new(900.0, 400.0)), true, true, (300.0, 220.0));
        assert!(l.window_size.x <= 276.0);
        assert!(l.window_size.y <= 196.0);
    }

    #[test]
    fn t12_zero_idle_animation_frames_and_rapid_updates() {
        let t0 = Instant::now();
        let mut slot = HudMessageSlot::default();
        let idle = HudPresentation::compute(&base_inputs(t0), &slot);
        assert!(!idle.wants_animation_frames(false));
        assert!(!idle.wants_animation_frames(true));

        // Rapid consecutive updates always keep the latest message cleanly
        for i in 0..50 {
            slot.set(
                HudMessage::new(format!("Update #{i}"), "SkyDesk", MessageSource::Runtime, MessagePriority::Normal, Some(RUNTIME_MSG_TTL), false, t0),
                t0,
            );
        }
        assert_eq!(slot.get(t0).unwrap().text, "Update #49");
    }

    #[test]
    fn t13_authoritative_stage_drives_pill_over_stale_voice_flags() {
        let t0 = Instant::now();
        let slot = HudMessageSlot::default();
        for (stage, expected_lbl) in [
            (ExecutionStage::Thinking, "Thinking"),
            (ExecutionStage::Observing, "Observing"),
            (ExecutionStage::Navigating, "Navigating"),
            (ExecutionStage::Working, "Working"),
            (ExecutionStage::Verifying, "Verifying"),
            (ExecutionStage::Waiting, "Waiting"),
            (ExecutionStage::Recovering, "Recovering"),
        ] {
            let mut inp = base_inputs(t0);
            inp.voice_listening = true;
            inp.live_state_speaking = true;
            inp.authoritative_stage = Some(stage);
            inp.authoritative_detail = Some(format!("Detail for {expected_lbl}"));
            inp.authoritative_updated_at = Some(t0);
            let p = HudPresentation::compute(&inp, &slot);
            assert_eq!(p.label, expected_lbl);
            assert_eq!(p.sub_label.as_deref(), Some(format!("Detail for {expected_lbl}").as_str()));
        }

        // Terminal Cancelled / Failed / Completed hold cleanly then auto-expire to Ready
        for (stage, expected_lbl, hold) in [
            (ExecutionStage::Cancelled, "Cancelled", CANCELLED_HOLD),
            (ExecutionStage::Failed, "Failed", ERROR_HOLD),
            (ExecutionStage::Completed, "Completed", COMPLETED_HOLD),
        ] {
            let mut inp = base_inputs(t0);
            inp.authoritative_stage = Some(stage);
            inp.authoritative_updated_at = Some(t0);
            assert_eq!(HudPresentation::compute(&inp, &slot).label, expected_lbl);

            inp.now = t0 + hold + Duration::from_millis(20);
            assert_eq!(HudPresentation::compute(&inp, &slot).state, OrbState::Idle);
        }
    }
}
