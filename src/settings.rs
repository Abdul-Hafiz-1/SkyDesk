use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CredentialProfile {
    pub name: String,
    /// Encrypted via Windows DPAPI in `settings.json`; never logged or displayed in plaintext.
    pub api_key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Mirrors the original "Keep focus in Skydive" setting.
    pub keep_focus: bool,
    /// Mirrors "Type to Skydive while it controls your apps".
    pub type_while_controlling: bool,
    /// Mirrors "Save task recordings".
    pub save_recordings: bool,
    /// Mirrors "Include microphone in recordings".
    pub recording_mic: bool,
    /// Mirrors "Save recordings to".
    pub recordings_dir: String,
    /// One of the nine recovered keys: none, xlow, low, medium, high, xhigh, 2xhigh, 3xhigh, max.
    pub reasoning: String,
    /// Model speed key; the original falls back to "fast" (FUN_14034f780 / FUN_1400f5a50).
    pub model_speed: String,
    /// One of: deliberate (2600 pt/s), balanced (5200 pt/s), fast (immediate).
    pub cursor_speed: String,
    /// One of: ControlSpace, ControlShiftSpace, ControlAltSpace.
    pub launcher_shortcut: String,
    /// Mirrors the custom instructions field; applied to the next new task.
    pub custom_instructions: String,
    /// Keep SkyDesk floating above other windows (always on screen).
    pub keep_on_top: bool,
    /// Optional AI brain: off | groq | gemini | openrouter | ollama (strict free-tier only; grok/cerebras excluded).
    pub ai_provider: String,
    /// Optional model override for the selected AI provider.
    pub ai_model: String,
    /// API key for active free-tier provider (stored encrypted via Windows DPAPI).
    pub ai_api_key: String,
    /// Optional separate free Google AI Studio key for Gemini Live / Vision.
    pub gemini_api_key: String,
    /// User-named Gemini credential profiles (DPAPI encrypted; strictly manual selection, never auto-rotated!).
    #[serde(default)]
    pub credential_profiles: Vec<CredentialProfile>,
    /// Active profile name inside `credential_profiles` (empty = use main `ai_api_key`/`gemini_api_key`).
    #[serde(default)]
    pub active_credential_profile: String,
    /// Optional custom endpoint override (e.g. Ollama URL).
    pub ai_endpoint: String,
    /// Enforce strict free-tier-only allowlist (cannot be bypassed to paid tiers).
    pub free_tier_only: bool,
    /// Daily per-provider request cap (0 = no local cap beyond provider free limit).
    pub max_daily_requests: u64,
    /// Default false = Light Frosted Glass matching Skydive reference screenshots.
    pub dark_mode: bool,
    /// Show SkyDesk's dedicated virtual cursor overlay and restore the physical mouse after clicks.
    pub virtual_cursor: bool,
    /// Pause/yield automatically when you physically move your mouse or type.
    pub human_yield: bool,
    /// Speech engine: "parakeet" (local CPU, default) | "sapi" (Windows Speech) | "gemini_live" (free-tier real-time audio).
    pub voice_engine: String,
    /// Explicit Gemini Live model ID (default: `models/gemini-live-1`). Never silently switches on error.
    pub live_model: String,
    /// Maximum Gemini Live session duration in minutes (1..=60).
    pub gemini_live_max_minutes: u32,
    /// Continuous live screen awareness (default false for privacy; user toggles on).
    pub screen_share_enabled: bool,
    /// Screenshot interval in milliseconds (default 2000 ms = 1 frame every 2s).
    pub screen_share_interval_ms: u64,
    /// Selected monitor index (0 = primary/first display).
    pub screen_share_monitor: usize,
    /// Optional microphone device index (None = system default).
    pub mic_device: Option<i32>,
    /// Offline local TTS enabled (Piper TTS).
    pub tts_enabled: bool,
    /// Require confirmation before higher-risk / destructive commands.
    pub confirm_risky_actions: bool,
    /// Local-only mode (never make any cloud network call).
    pub local_only_mode: bool,
    /// Quiet-period ms before resuming after physical user input.
    pub pointer_quiet_ms: u64,
    pub keyboard_quiet_ms: u64,
    pub click_quiet_ms: u64,
    /// Conservative default scroll increment in wheel notches (default 1).
    pub scroll_default_notches: i32,
    /// Typing strategy: "natural" (SendInput keystrokes, default) | "clipboard" | "instant".
    pub typing_mode: String,
    /// Delay per character in ms for natural keyboard typing (default 18 ms).
    pub typing_delay_ms: u64,
    /// Target frame rate during temporary Precision interaction mode (default 2.0 fps).
    pub precision_capture_fps: f32,
    /// UI settle delay in ms after a mutating desktop action before post-action observation.
    pub action_settle_ms: u64,
    /// Optional continuous real-time frame streaming (default false to protect Free-tier quota).
    pub continuous_vision_enabled: bool,
    /// Target FPS when continuous vision is enabled (default 1.0 fps; Precision mode raises to precision_capture_fps).
    pub continuous_vision_fps: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        let recordings_dir = dirs_pictures()
            .map(|p| p.join("SkyDesk Recordings").to_string_lossy().to_string())
            .unwrap_or_else(|| "Recordings".to_string());
        Self {
            keep_focus: false,
            type_while_controlling: true,
            save_recordings: false,
            recording_mic: true,
            recordings_dir,
            reasoning: "medium".to_string(),
            model_speed: "fast".to_string(),
            cursor_speed: "balanced".to_string(),
            launcher_shortcut: "ControlSpace".to_string(),
            custom_instructions: String::new(),
            keep_on_top: true,
            ai_provider: "off".to_string(),
            ai_model: String::new(),
            ai_api_key: String::new(),
            gemini_api_key: String::new(),
            credential_profiles: Vec::new(),
            active_credential_profile: String::new(),
            ai_endpoint: String::new(),
            free_tier_only: true,
            max_daily_requests: 500,
            dark_mode: false,
            virtual_cursor: true,
            human_yield: true,
            voice_engine: "parakeet".to_string(),
            live_model: crate::live_models::DEFAULT_LIVE_MODEL.to_string(),
            gemini_live_max_minutes: 60,
            screen_share_enabled: false,
            screen_share_interval_ms: 2000,
            screen_share_monitor: 0,
            mic_device: None,
            tts_enabled: false,
            confirm_risky_actions: true,
            local_only_mode: false,
            pointer_quiet_ms: 1200,
            keyboard_quiet_ms: 800,
            click_quiet_ms: 1000,
            scroll_default_notches: 1,
            typing_mode: "natural".to_string(),
            typing_delay_ms: 18,
            precision_capture_fps: 2.0,
            action_settle_ms: 350,
            continuous_vision_enabled: false,
            continuous_vision_fps: 1.0,
        }
    }
}

impl AppSettings {
    pub fn shortcut_label(&self) -> &'static str {
        match self.launcher_shortcut.as_str() {
            "ControlShiftSpace" => "Ctrl + Shift + Space",
            "ControlAltSpace" => "Ctrl + Alt + Space",
            _ => "Ctrl + Space",
        }
    }

    /// Display labels for the nine reasoning keys recovered from the original table at
    /// `0x140a97048` (`none, xlow, low, medium, high, xhigh, 2xhigh, 3xhigh, max`). The keys are
    /// recovered; these English captions are rebuilt because the labels arrive from the service.
    pub fn reasoning_label(&self) -> &'static str {
        match self.reasoning.as_str() {
            "none" => "None",
            "xlow" => "Extra low",
            "low" => "Low",
            "high" => "High",
            "xhigh" => "Extra high",
            "2xhigh" => "2× high",
            "3xhigh" => "3× high",
            "max" => "Max",
            _ => "Medium",
        }
    }

    pub fn model_speed_label(&self) -> &'static str {
        match self.model_speed.as_str() {
            "fast" => "Default",
            "instant" => "Instant",
            "low" => "Low",
            "medium" => "Medium",
            "high" => "High",
            "extra-high" => "Extra high",
            "pro" => "Pro",
            "max" => "Max",
            _ => "Default",
        }
    }

    #[allow(dead_code)]
    pub fn cursor_speed_label(&self) -> &'static str {
        match self.cursor_speed.as_str() {
            "deliberate" => "Deliberate",
            "fast" => "Fast",
            _ => "Balanced",
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("SkyDesk");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn pictures_dir() -> PathBuf {
    dirs_pictures().unwrap_or_else(|| data_dir().join("Pictures"))
}

pub fn dirs_pictures() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    let mut p = PathBuf::from(profile);
    p.push("Pictures");
    Some(p)
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn notes_path() -> PathBuf {
    data_dir().join("notes.json")
}

impl AppSettings {
    pub fn load() -> Self {
        let mut s: Self = match fs::read_to_string(settings_path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        let had_plain = (!s.ai_api_key.is_empty() && !s.ai_api_key.starts_with("dpapi:"))
            || (!s.gemini_api_key.is_empty() && !s.gemini_api_key.starts_with("dpapi:"))
            || s.credential_profiles.iter().any(|p| !p.api_key.is_empty() && !p.api_key.starts_with("dpapi:"));
        s.ai_api_key = crate::security::unprotect_secret(&s.ai_api_key);
        s.gemini_api_key = crate::security::unprotect_secret(&s.gemini_api_key);
        for p in &mut s.credential_profiles {
            p.api_key = crate::security::unprotect_secret(&p.api_key);
        }
        // Migrate legacy plaintext API key to Windows DPAPI automatically.
        if had_plain {
            s.save();
        }
        // Optional .env fallback (never written back to settings.json).
        if s.ai_api_key.is_empty() && s.ai_provider == "groq" {
            if let Ok(k) = std::env::var("GROQ_API_KEY") {
                s.ai_api_key = k;
            }
        }
        if s.gemini_api_key.is_empty() {
            if let Ok(k) = std::env::var("GOOGLE_API_KEY") {
                s.gemini_api_key = k;
            }
        }
        // Enforce free-tier-only guard: never allow excluded paid/trial providers.
        s.free_tier_only = true;
        if s.ai_provider == "grok" || s.ai_provider == "cerebras" {
            s.ai_provider = "off".to_string();
        }
        if crate::live_models::validate_selection(&s.live_model).is_err() {
            s.live_model = crate::live_models::DEFAULT_LIVE_MODEL.to_string();
        }
        s
    }

    pub fn save(&self) {
        let mut copy = self.clone();
        copy.ai_api_key = crate::security::protect_secret(&self.ai_api_key);
        copy.gemini_api_key = crate::security::protect_secret(&self.gemini_api_key);
        for p in &mut copy.credential_profiles {
            p.api_key = crate::security::protect_secret(&p.api_key);
        }
        if let Ok(text) = serde_json::to_string_pretty(&copy) {
            let _ = fs::write(settings_path(), text);
        }
    }
}
