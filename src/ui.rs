use crate::agent;
use crate::ai;
use crate::conversation::{self, ConversationStore};
use crate::cursor_overlay;
use crate::diagnostics;
use crate::engine::{self, Action};
use crate::execution;
use crate::gemini_live::{GeminiLiveProcess, LiveEvent};
use crate::hud::{
    self, AudioLevelSample, HudInputs, HudLayout, HudMessage, HudMessageSlot, HudPresentation,
    HudTokens, MessageLayoutCache, MessagePriority, MessageSource,
};
use crate::input_monitor;
use crate::providers;
use crate::router::{self, IntentCategory};
use crate::screen_perception::{self, ScreenScheduler};
use crate::security::{self, PermissionLevel};
use crate::settings::{self, AppSettings};
use crate::theme::*;
use crate::voice::{self, VoiceEvent, VoiceProcess};
use crate::win;
use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, Context, CursorIcon, FontId, Id, Key, Layout, Margin,
    Modifiers, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2,
    ViewportCommand,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const WINDOW_W: f32 = 820.0;
pub const WINDOW_H: f32 = 540.0;
pub const COMPACT_W: f32 = 280.0;
pub const COMPACT_H: f32 = 112.0;
const DOUBLE_ESC_WINDOW: Duration = Duration::from_millis(420);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavPage {
    Home,
    Settings,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsSection {
    General,
    VoiceAudio,
    Appearance,
    AiModels,
    Privacy,
    Performance,
    About,
}

impl SettingsSection {
    const ALL: [SettingsSection; 7] = [
        Self::General,
        Self::VoiceAudio,
        Self::Appearance,
        Self::AiModels,
        Self::Privacy,
        Self::Performance,
        Self::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::VoiceAudio => "Voice & Audio",
            Self::Appearance => "Appearance",
            Self::AiModels => "AI & Models",
            Self::Privacy => "Privacy",
            Self::Performance => "Performance",
            Self::About => "About",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TaskStatus {
    Working,
    Done,
    Failed,
    Stopped,
}

impl TaskStatus {
    fn label(self) -> &'static str {
        match self {
            TaskStatus::Working => "Working",
            TaskStatus::Done => "Done",
            TaskStatus::Failed => "Needs attention",
            TaskStatus::Stopped => "Stopped",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TaskRecord {
    id: u64,
    title: String,
    prompt: String,
    status: TaskStatus,
    time: String,
    log: Vec<String>,
    notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceState {
    Off,
    Starting,
    Listening,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivityKind {
    Info,
    Success,
    Error,
    Warn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKind {
    Main,
    Reasoning,
    ModelSpeed,
    Feedback,
}

enum EngineMsg {
    Log { task_id: u64, line: String },
    Stage { task_id: u64, stage: crate::task_state::ExecutionStage, detail: String },
    Progress { task_id: u64, text: String, stage: crate::task_state::ExecutionStage },
    Done { task_id: u64, result: String, restore: bool },
    Failed { task_id: u64, error: String, restore: bool },
    AiReply { task_id: u64, reply: String, command: String },
    AgentFinished { task_id: u64, reply: String, provider: String, items: Vec<String> },
    LedgerUpdated(agent::ledger::TaskLedger),
    Cancelled { task_id: u64, message: String },
    SpeedTest(Result<u128, String>),
}

struct ScreenshotCfg {
    path: PathBuf,
    log_path: PathBuf,
    frames: u32,
    requested: bool,
    started: Instant,
}

type LiveToolMsg = (String, String, serde_json::Value, Option<screen_perception::ScreenFrame>);

pub struct SkyDeskApp {
    settings: AppSettings,
    conversations: ConversationStore,
    draft: String,
    tasks: Vec<TaskRecord>,
    next_task_id: u64,
    selected_task: usize,
    notes_dir: String,

    voice: Option<VoiceProcess>,
    live: Option<GeminiLiveProcess>,
    live_tool_tx: Sender<LiveToolMsg>,
    live_tool_rx: Receiver<LiveToolMsg>,
    live_in_buf: String,
    live_in_updated_at: Option<Instant>,
    live_intent: agent::intent_engine::IncrementalIntent,
    live_out_buf: String,
    live_out_updated_at: Option<Instant>,
    live_speaking_state: bool,
    mic_audio: AudioLevelSample,
    tts_audio: AudioLevelSample,
    screen_sched: ScreenScheduler,
    screen_hint_tx: Sender<(String, String)>,
    screen_hint_rx: Receiver<(String, String)>,
    last_uia_hint_window: String,
    last_uia_hint: String,
    screen_live_active: bool,
    live_quota_exhausted_until: Option<Instant>,
    voice_state: VoiceState,
    voice_started_at: Option<Instant>,

    working: Option<u64>,
    working_since: Option<Instant>,
    last_completed_at: Option<Instant>,
    last_cancelled_at: Option<Instant>,
    last_error_at: Option<Instant>,
    active_cancel: Option<Arc<AtomicBool>>,
    active_pause: Option<Arc<AtomicBool>>,
    task_ledger: agent::ledger::TaskLedger,
    approvals: agent::approval::ApprovalQueue,
    hud_msg: HudMessageSlot,
    msg_layout_cache: MessageLayoutCache,
    last_compact_size: Option<Vec2>,
    last_exec_event_seq: u64,
    last_auth_rev: u64,
    last_auth_stage_at: Option<Instant>,
    subtitle_dark_theme: bool,
    last_lum_sample: Option<Instant>,
    pending_confirm: Option<String>,
    tts: Option<voice::LocalTts>,
    activity: String,
    activity_kind: ActivityKind,
    last_submit: Option<Instant>,

    engine_tx: Sender<EngineMsg>,
    engine_rx: Receiver<EngineMsg>,

    show_settings: bool,
    nav_page: NavPage,
    settings_section: SettingsSection,
    orb_ctrl: OrbController,
    shot_orb_override: Option<OrbState>,
    compact_hud: bool,
    ai_speed_status: Option<String>,
    menu: Option<MenuKind>,
    menu_just_opened: bool,
    feedback_text: String,
    feedback_saved: Option<String>,
    pinned: bool,

    start: Instant,
    composer_id: Id,
    focus_requested: bool,
    request_submit: bool,
    prev_hotkey_down: bool,
    prev_esc_down: bool,
    last_esc_press: Option<Instant>,
    esc_hint_until: Option<Instant>,

    screenshot: Option<ScreenshotCfg>,
}

impl SkyDeskApp {
    pub fn new(cc: &eframe::CreationContext<'_>, screenshot_path: Option<PathBuf>) -> Self {
        configure_fonts(&cc.egui_ctx);
        configure_style(&cc.egui_ctx);

        let is_shot = screenshot_path.is_some();
        // Screenshot mode renders a clean, deterministic first-run view: saved
        // settings and task history from earlier sessions are ignored.
        let settings = if is_shot { AppSettings::default() } else { AppSettings::load() };
        let conversations = if is_shot { ConversationStore::default() } else { ConversationStore::load() };
        let mut tasks = if is_shot { Vec::new() } else { load_tasks() };
        if tasks.is_empty() {
            tasks.push(welcome_task());
        }
        let next_task_id = tasks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        let selected_task = tasks.len().saturating_sub(1);
        // A task interrupted by a previous shutdown cannot still be running.
        for t in &mut tasks {
            if t.status == TaskStatus::Working {
                t.status = TaskStatus::Stopped;
                t.log.push("• Interrupted when SkyDesk last closed.".to_string());
            }
        }

        let (engine_tx, engine_rx) = mpsc::channel();
        let (live_tool_tx, live_tool_rx) = mpsc::channel();
        let (screen_hint_tx, screen_hint_rx) = mpsc::channel();
        let screenshot = screenshot_path.map(|path| {
            let log_path = path.with_extension("log");
            ScreenshotCfg { path, log_path, frames: 0, requested: false, started: Instant::now() }
        });

        let ctx = cc.egui_ctx.clone();
        let initial_pinned = if is_shot { false } else { settings.keep_on_top };
        if !is_shot {
            ctx.memory_mut(|m| m.request_focus(Id::new("composer_text")));
            if initial_pinned {
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            }
        } else {
            // Keep the testing window at the bottom of the z-order.
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnBottom));
        }

        let mut app = Self {
            settings,
            conversations,
            draft: String::new(),
            tasks,
            next_task_id,
            selected_task,
            notes_dir: "Tasks".to_string(),
            voice: None,
            live: None,
            live_tool_tx,
            live_tool_rx,
            live_in_buf: String::new(),
            live_in_updated_at: None,
            live_intent: agent::intent_engine::IncrementalIntent::default(),
            live_out_buf: String::new(),
            live_out_updated_at: None,
            live_speaking_state: false,
            mic_audio: AudioLevelSample::default(),
            tts_audio: AudioLevelSample::default(),
            screen_sched: ScreenScheduler::default(),
            screen_hint_tx,
            screen_hint_rx,
            last_uia_hint_window: String::new(),
            last_uia_hint: String::new(),
            screen_live_active: false,
            live_quota_exhausted_until: None,
            voice_state: VoiceState::Off,
            voice_started_at: None,
            working: None,
            working_since: None,
            last_completed_at: None,
            last_cancelled_at: None,
            last_error_at: None,
            active_cancel: None,
            active_pause: None,
            task_ledger: if is_shot { agent::ledger::TaskLedger::default() } else { agent::ledger::TaskLedger::load().unwrap_or_default() },
            approvals: agent::approval::ApprovalQueue::default(),
            hud_msg: HudMessageSlot::default(),
            msg_layout_cache: MessageLayoutCache::default(),
            last_compact_size: None,
            last_exec_event_seq: 0,
            last_auth_rev: 0,
            last_auth_stage_at: None,
            subtitle_dark_theme: true,
            last_lum_sample: None,
            pending_confirm: None,
            tts: None,
            activity: "Ready — type a command or press the microphone to speak.".to_string(),
            activity_kind: ActivityKind::Info,
            last_submit: None,
            engine_tx,
            engine_rx,
            show_settings: false,
            nav_page: NavPage::Home,
            settings_section: SettingsSection::General,
            orb_ctrl: OrbController::default(),
            shot_orb_override: None,
            compact_hud: !is_shot,
            ai_speed_status: None,
            menu: None,
            menu_just_opened: false,
            feedback_text: String::new(),
            feedback_saved: None,
            pinned: initial_pinned,
            start: Instant::now(),
            composer_id: Id::new("composer_text"),
            focus_requested: !is_shot,
            request_submit: false,
            prev_hotkey_down: false,
            prev_esc_down: false,
            last_esc_press: None,
            esc_hint_until: None,
            screenshot,
        };
        if is_shot {
            app.apply_screenshot_scenario();
        }
        app
    }

    /// Screenshot-mode only: `SKYDESK_SHOT_SCENARIO=working|listening|settings|menu|reasoning|feedback`
    /// renders a secondary UI state for visual checks without touching real input.
    fn apply_screenshot_scenario(&mut self) {
        let scenario = std::env::var("SKYDESK_SHOT_SCENARIO").unwrap_or_default();
        match scenario.as_str() {
            "working" => {
                let id = self.next_task_id;
                self.next_task_id += 1;
                self.tasks.push(TaskRecord {
                    id,
                    title: "Opening OBS Studio".to_string(),
                    prompt: "Open OBS Studio and start recording.".to_string(),
                    status: TaskStatus::Working,
                    time: now_label(),
                    log: vec![
                        "Resolving application: OBS Studio...".to_string(),
                        "Launching OBS Studio (bin\\64bit)...".to_string(),
                        "Verifying main window...".to_string(),
                    ],
                    notes: vec![],
                });
                self.selected_task = self.tasks.len() - 1;
                self.working = Some(id);
                self.working_since = Some(Instant::now());
                self.draft = String::new();
                self.task_ledger = agent::ledger::TaskLedger::new("Open OBS Studio and start recording.");
                let s1 = self.task_ledger.add_step("Resolving application: OBS Studio...", "found", PermissionLevel::LowRisk);
                let s2 = self.task_ledger.add_step("Launching OBS Studio...", "verified", PermissionLevel::LowRisk);
                let s3 = self.task_ledger.add_step("Starting recording...", "recording", PermissionLevel::LowRisk);
                let _s4 = self.task_ledger.add_step("Recording started successfully!", "confirmed", PermissionLevel::LowRisk);
                self.task_ledger.record_step_outcome(s1, true, true, "obs64.exe", "exact");
                self.task_ledger.record_step_outcome(s2, true, true, "OBS 33.0.1", "verified");
                self.task_ledger.mark_executing(s3);
                self.shot_orb_override = Some(OrbState::Working);
                self.set_activity(ActivityKind::Info, "Working on step 3 of 4...");
            }
            "listening" => {
                self.voice_state = VoiceState::Listening;
                self.voice_started_at = Some(Instant::now());
                self.set_activity(ActivityKind::Info, "Listening — say a command such as “open notepad”.");
            }
            "settings" => {
                self.show_settings = true;
                self.nav_page = NavPage::Settings;
                self.settings_section = SettingsSection::General;
            }
            "settings_ai" => {
                self.show_settings = true;
                self.nav_page = NavPage::Settings;
                self.settings_section = SettingsSection::AiModels;
            }
            "about" => {
                self.nav_page = NavPage::About;
            }
            "caption" => {
                self.set_hud_message(
                    "Hello everyone — I'll be right back in five minutes.",
                    "Screen Message",
                    MessageSource::UserCaption,
                    MessagePriority::High,
                    None,
                    true,
                );
            }
            "compact" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Idle);
            }
            "compact_listening" => {
                self.compact_hud = true;
                self.voice_state = VoiceState::Listening;
                self.voice_started_at = Some(Instant::now());
                self.shot_orb_override = Some(OrbState::Listening);
            }
            "compact_understanding" => {
                self.compact_hud = true;
                self.live_in_buf = "Open OBS Studio and...".to_string();
                self.live_in_updated_at = Some(Instant::now());
                self.shot_orb_override = Some(OrbState::Understanding);
            }
            "compact_working" => {
                self.compact_hud = true;
                let id = self.next_task_id;
                self.next_task_id += 1;
                self.tasks.push(TaskRecord {
                    id,
                    title: "Opening OBS Studio".to_string(),
                    prompt: "open OBS Studio and start recording".to_string(),
                    status: TaskStatus::Working,
                    time: now_label(),
                    log: vec![],
                    notes: vec![],
                });
                self.selected_task = self.tasks.len() - 1;
                self.working = Some(id);
                self.working_since = Some(Instant::now());
                self.shot_orb_override = Some(OrbState::Working);
            }
            "compact_speaking" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Speaking);
            }
            "compact_success" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Success);
            }
            "compact_error" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Error);
            }
            "compact_thinking" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Thinking);
            }
            "compact_observing" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Observing);
            }
            "compact_navigating" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Navigating);
            }
            "compact_verifying" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Verifying);
            }
            "compact_waiting" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Waiting);
            }
            "compact_recovering" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Recovering);
            }
            "compact_failed" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Failed);
            }
            "compact_cancelled" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Cancelled);
            }
            "compact_short" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Success);
                self.subtitle_dark_theme = false;
                self.set_hud_message("Done — Notepad is open.", "SkyDesk", MessageSource::Runtime, MessagePriority::Normal, None, false);
            }
            "compact_caption" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Working);
                self.subtitle_dark_theme = false;
                self.set_hud_message(
                    "I am opening the My Photos folder for you and positioning it cleanly.",
                    "SkyDesk",
                    MessageSource::Runtime,
                    MessagePriority::Normal,
                    None,
                    true,
                );
            }
            "compact_caption_dark" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Idle);
                self.subtitle_dark_theme = true;
                self.set_hud_message(
                    "I am opening the My Photos folder for you and positioning it cleanly.",
                    "Screen Message",
                    MessageSource::UserCaption,
                    MessagePriority::High,
                    None,
                    true,
                );
            }
            "compact_long" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Working);
                self.subtitle_dark_theme = false;
                self.set_hud_message(
                    "I am opening OBS Studio from your installed desktop shortcuts, verifying that the main window is visible on your primary display, checking audio input devices, and preparing the recording profile cleanly before starting capture.",
                    "SkyDesk",
                    MessageSource::Runtime,
                    MessagePriority::Normal,
                    None,
                    true,
                );
            }
            "compact_path" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Error);
                self.subtitle_dark_theme = false;
                self.set_hud_message(
                    r"Could not launch C:\Users\Administrator\Documents\VeryLongProjectFolderName\SubDirectory\ReleaseBuilds\skydesk.exe",
                    "Error",
                    MessageSource::Error,
                    MessagePriority::Critical,
                    None,
                    true,
                );
            }
            "compact_unicode" => {
                self.compact_hud = true;
                self.shot_orb_override = Some(OrbState::Success);
                self.subtitle_dark_theme = false;
                self.set_hud_message(
                    "完了しました — Saved café naïve résumé & verified 中文 日本語 output cleanly.",
                    "SkyDesk",
                    MessageSource::Runtime,
                    MessagePriority::Normal,
                    None,
                    true,
                );
            }
            "menu" => self.menu = Some(MenuKind::Main),
            "reasoning" => self.menu = Some(MenuKind::Reasoning),
            "feedback" => self.menu = Some(MenuKind::Feedback),
            _ => {}
        }
    }

    fn is_screenshot_mode(&self) -> bool {
        self.screenshot.is_some()
    }

    fn now_t(&self) -> f32 {
        self.start.elapsed().as_secs_f32()
    }

    fn active_task_index(&self) -> Option<usize> {
        let id = self.working?;
        self.tasks.iter().position(|t| t.id == id)
    }

    fn set_hud_message(
        &mut self,
        text: impl Into<String>,
        sender: impl Into<String>,
        source: MessageSource,
        priority: MessagePriority,
        ttl: Option<Duration>,
        dismissible: bool,
    ) {
        let now = Instant::now();
        self.hud_msg.set(
            HudMessage::new(text, sender, source, priority, ttl, dismissible, now),
            now,
        );
    }

    fn set_activity(&mut self, kind: ActivityKind, text: impl Into<String>) {
        self.activity_kind = kind;
        self.activity = text.into();
    }

    fn save_tasks(&self) {
        if self.is_screenshot_mode() {
            return;
        }
        let mut tasks = self.tasks.clone();
        if tasks.len() > 40 {
            let drop_count = tasks.len() - 40;
            tasks.drain(1..1 + drop_count);
        }
        if let Ok(text) = serde_json::to_string_pretty(&tasks) {
            let _ = fs::write(settings::notes_path(), text);
        }
    }

    // ----------------------------------------------------------------- input modes

    fn handle_composer_keys(&mut self, ctx: &Context) {
        let focused = ctx.memory(|m| m.has_focus(self.composer_id));
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.set_compact_hud(ctx, false);
            self.show_settings = !self.show_settings;
            self.menu = None;
            return;
        }
        if !focused {
            return;
        }
        // Enter sends; Ctrl+Enter sends; Shift+Enter is left for TextEdit (newline).
        let submit = ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::COMMAND, Key::Enter)
        });
        let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if escape {
            if !self.draft.is_empty() {
                self.draft.clear();
                self.last_submit = None;
                self.set_activity(ActivityKind::Info, "Draft cleared.");
            } else {
                ctx.memory_mut(|m| m.surrender_focus(self.composer_id));
            }
        }
        if submit {
            if self.draft.trim().is_empty() {
                if self.voice_state == VoiceState::Off && self.working.is_none() {
                    // Empty Enter is a gentle prompt, not an error.
                    self.set_activity(ActivityKind::Info, "Type a command, or press the mic to speak.");
                }
            } else {
                self.request_submit = true;
            }
        }
    }

    fn poll_engine(&mut self, ctx: &Context) {
        while let Ok(msg) = self.engine_rx.try_recv() {
            match msg {
                EngineMsg::Log { task_id, line } => {
                    if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                        if task.status == TaskStatus::Working {
                            let stamp = now_label();
                            task.log.push(format!("{stamp}  {line}"));
                        }
                    }
                    if self.working == Some(task_id) {
                        self.set_activity(ActivityKind::Info, line);
                    }
                }
                EngineMsg::Stage { task_id, stage, detail } => {
                    if self.working == Some(task_id) {
                        self.last_auth_rev = crate::task_state::global().snapshot().revision;
                        self.last_auth_stage_at = Some(Instant::now());
                        if !detail.is_empty() && stage.is_executing() {
                            self.set_activity(ActivityKind::Info, format!("{}: {detail}", stage.label()));
                        }
                    }
                }
                EngineMsg::Progress { task_id, text, stage } => {
                    if self.working == Some(task_id) {
                        let snap = crate::task_state::global().snapshot();
                        let safe = crate::task_state::guard_response_consistency(stage, snap.verified, &text);
                        if !safe.is_empty() {
                            self.set_hud_message(
                                safe.clone(),
                                format!("SkyDesk · {}", stage.label()),
                                MessageSource::Runtime,
                                MessagePriority::Normal,
                                Some(hud::RUNTIME_MSG_TTL),
                                true,
                            );
                            if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                                if task.status == TaskStatus::Working {
                                    task.log.push(format!("{}  · [{}] {safe}", now_label(), stage.label()));
                                }
                            }
                            self.set_activity(ActivityKind::Info, safe);
                        }
                    }
                }
                EngineMsg::Done { task_id, result, restore } => {
                    let is_current = self.working == Some(task_id);
                    if is_current {
                        self.working = None;
                        self.working_since = None;
                    }
                    if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                        if task.status == TaskStatus::Working {
                            task.status = TaskStatus::Done;
                            task.log.push(format!("{}  ✓ {result}", now_label()));
                        } else {
                            task.log.push(format!("{}  • Completed in background: {result}", now_label()));
                        }
                    }
                    if is_current {
                        diagnostics::record(task_id, "task_done", true, &result);
                        self.last_completed_at = Some(Instant::now());
                        self.last_error_at = None;
                        self.set_activity(ActivityKind::Success, result);
                        engine::play_cue("done");
                        if self.settings.save_recordings {
                            save_task_recording(&self.settings.recordings_dir, task_id, &self.tasks);
                        }
                        let idx = self.tasks.iter().position(|t| t.id == task_id);
                        if let Some(i) = idx {
                            self.selected_task = i;
                        }
                    }
                    if restore {
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    }
                    self.save_tasks();
                }
                EngineMsg::Failed { task_id, error, restore } => {
                    let is_current = self.working == Some(task_id);
                    if is_current {
                        self.working = None;
                        self.working_since = None;
                    }
                    if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                        if task.status == TaskStatus::Working {
                            task.status = TaskStatus::Failed;
                            task.log.push(format!("{}  ! {error}", now_label()));
                        } else {
                            task.log.push(format!("{}  ! Background action failed: {error}", now_label()));
                        }
                    }
                    if is_current {
                        diagnostics::record(task_id, "task_failed", false, &error);
                        self.last_error_at = Some(Instant::now());
                        self.last_completed_at = None;
                        self.set_hud_message(
                            format!("Could not complete: {error}"),
                            "Error",
                            MessageSource::Error,
                            MessagePriority::Critical,
                            Some(hud::ERROR_MSG_TTL),
                            true,
                        );
                        self.conversations.record_error(&error, Some(task_id));
                        self.conversations.save();
                        self.set_activity(ActivityKind::Error, format!("Could not complete: {error}"));
                        let idx = self.tasks.iter().position(|t| t.id == task_id);
                        if let Some(i) = idx {
                            self.selected_task = i;
                        }
                    }
                    if restore {
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    }
                    self.save_tasks();
                }
                EngineMsg::AiReply { task_id, reply, command } => {
                    let is_current = self.working == Some(task_id);
                    if is_current {
                        self.working = None;
                        self.working_since = None;
                        self.active_cancel = None;
                    }
                    let shown = if !reply.is_empty() {
                        reply.clone()
                    } else if !command.is_empty() {
                        format!("Running: {command}")
                    } else {
                        "Done.".to_string()
                    };
                    self.set_hud_message(
                        shown.clone(),
                        "SkyDesk AI",
                        MessageSource::Runtime,
                        MessagePriority::Normal,
                        Some(hud::RUNTIME_MSG_TTL),
                        true,
                    );
                    if self.settings.tts_enabled {
                        if self.tts.is_none() {
                            self.tts = voice::LocalTts::spawn();
                        }
                        if let Some(tts) = self.tts.as_mut() {
                            tts.speak(&shown);
                        }
                    }
                    if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                        task.status = TaskStatus::Done;
                        task.log.push(format!("{}  ✓ AI: {shown}", now_label()));
                    }
                    if is_current {
                        diagnostics::record(task_id, "ai_reply", true, truncate_chars(&shown, 100));
                        self.last_completed_at = Some(Instant::now());
                        self.last_error_at = None;
                        self.conversations.record_assistant(&shown, Some(task_id));
                        self.conversations.save();
                        self.set_activity(ActivityKind::Success, shown);
                    }
                    self.save_tasks();
                    let cmd_trim = command.trim();
                    if !cmd_trim.is_empty() {
                        let parsed = engine::parse(cmd_trim);
                        if !matches!(parsed, Action::Unknown(_) | Action::Stop | Action::Listen) {
                            self.draft = cmd_trim.to_string();
                            self.submit_draft(ctx);
                        }
                    }
                }
                EngineMsg::AgentFinished { task_id, reply, provider, items } => {
                    let is_current = self.working == Some(task_id);
                    if is_current {
                        self.working = None;
                        self.working_since = None;
                        self.active_cancel = None;
                    }
                    self.conversations.record_assistant(&reply, Some(task_id));
                    if !items.is_empty() {
                        self.conversations.active_mut().last_result_items = items;
                    }
                    self.conversations.save();
                    let sender_lbl = if provider.is_empty() {
                        "SkyDesk".to_string()
                    } else {
                        format!("SkyDesk ({provider})")
                    };
                    self.set_hud_message(
                        reply.clone(),
                        sender_lbl,
                        MessageSource::Runtime,
                        MessagePriority::Normal,
                        Some(hud::RUNTIME_MSG_TTL),
                        true,
                    );
                    if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                        task.status = TaskStatus::Done;
                        task.log.push(format!("{}  ✓ {reply}", now_label()));
                    }
                    if is_current {
                        self.last_completed_at = Some(Instant::now());
                        self.last_error_at = None;
                        self.set_activity(ActivityKind::Success, reply.clone());
                    }
                    if self.settings.tts_enabled {
                        if self.tts.is_none() {
                            self.tts = voice::LocalTts::spawn();
                        }
                        if let Some(tts) = self.tts.as_mut() {
                            tts.speak(&reply);
                        }
                    }
                    self.save_tasks();
                }
                EngineMsg::LedgerUpdated(ledger) => {
                    self.task_ledger = ledger;
                }
                EngineMsg::Cancelled { task_id, message } => {
                    let is_current = self.working == Some(task_id);
                    if is_current {
                        self.working = None;
                        self.working_since = None;
                        self.active_cancel = None;
                        self.active_pause = None;
                    }
                    if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                        task.status = TaskStatus::Stopped;
                        task.log.push(format!("{}  ↷ {message}", now_label()));
                    }
                    if is_current {
                        diagnostics::record(task_id, "task_cancelled", false, &message);
                        self.last_cancelled_at = Some(Instant::now());
                        self.last_completed_at = None;
                        self.hud_msg.clear_active_transient();
                        self.set_activity(ActivityKind::Warn, message);
                    }
                    self.save_tasks();
                }
                EngineMsg::SpeedTest(res) => {
                    self.ai_speed_status = Some(match res {
                        Ok(ms) => format!("Connected in {ms} ms!"),
                        Err(e) => format!("Failed: {e}"),
                    });
                }
            }
        }
    }

    fn poll_voice(&mut self, ctx: &Context) {
        let mut events = Vec::new();
        if let Some(proc) = self.voice.as_ref() {
            while let Ok(ev) = proc.rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                VoiceEvent::Status(msg) => {
                    self.set_activity(ActivityKind::Info, msg);
                }
                VoiceEvent::Ready => {
                    self.voice_state = VoiceState::Listening;
                    self.voice_started_at = Some(Instant::now());
                    self.last_error_at = None;
                    engine::play_cue("start");
                    if self.working.is_none() {
                        self.set_activity(ActivityKind::Info, "Listening — speak a command.");
                    }
                }
                VoiceEvent::Level(lvl) => {
                    self.mic_audio.record(lvl, Instant::now());
                }
                VoiceEvent::Text(text) => {
                    let text = text.trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    // Echo protection: if TTS is actively speaking, only allow explicit stop/barge-in.
                    if self.tts.as_ref().is_some_and(|t| t.speaking) {
                        let low = text.to_lowercase();
                        if low.contains("stop") || low.contains("cancel") || low.contains("quiet") {
                            if let Some(tts) = self.tts.as_mut() {
                                tts.stop();
                            }
                            self.tts_audio.clear();
                            self.set_activity(ActivityKind::Info, "Speech interrupted.");
                        }
                        continue;
                    }
                    self.draft = text.clone();
                    self.set_hud_message(
                        text.clone(),
                        "You",
                        MessageSource::Voice,
                        MessagePriority::Normal,
                        Some(hud::CAPTION_MSG_TTL),
                        true,
                    );
                    self.set_activity(ActivityKind::Info, format!("Heard “{text}”"));
                    // Allow instant mid-task steering/interruption while dictating.
                    self.submit_draft(ctx);
                }
                VoiceEvent::Error(err) => {
                    self.voice = None;
                    self.voice_state = VoiceState::Unavailable;
                    self.voice_started_at = None;
                    self.mic_audio.clear();
                    self.last_error_at = Some(Instant::now());
                    self.set_activity(
                        ActivityKind::Error,
                        format!("Voice unavailable — {err}. Type a command instead, or click the mic to retry."),
                    );
                }
                VoiceEvent::Exited => {
                    if matches!(self.voice_state, VoiceState::Starting | VoiceState::Listening) {
                        self.voice = None;
                        self.voice_state = VoiceState::Unavailable;
                        self.voice_started_at = None;
                        self.mic_audio.clear();
                        self.last_error_at = Some(Instant::now());
                        self.set_activity(
                            ActivityKind::Error,
                            "Voice unavailable — the speech process ended. Check microphone privacy settings, then click the mic to retry.",
                        );
                    }
                }
            }
        }
    }

    fn poll_global_input(&mut self, ctx: &Context) {
        if self.is_screenshot_mode() {
            return;
        }
        let now = Instant::now();
        let ctrl = win::key_down(0x11);
        let shift = win::key_down(0x10);
        let alt = win::key_down(0x12);
        let space = win::key_down(0x20);
        let esc = win::key_down(0x1B);

        let combo = ctrl
            && space
            && match self.settings.launcher_shortcut.as_str() {
                "ControlShiftSpace" => shift && !alt,
                "ControlAltSpace" => alt && !shift,
                _ => !shift && !alt,
            };
        let combo_edge = combo && !self.prev_hotkey_down;
        self.prev_hotkey_down = combo;

        if combo_edge {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.set_compact_hud(ctx, false);
            self.show_settings = false;
            self.menu = None;
            if self.settings.launcher_shortcut == "ControlShiftSpace" {
                self.start_voice(ctx);
            } else {
                self.focus_requested = true;
                if self.working.is_none() && self.voice_state != VoiceState::Listening {
                    self.set_activity(
                        ActivityKind::Info,
                        format!("{} — composer ready.", self.settings.shortcut_label()),
                    );
                }
            }
        }

        let esc_edge = esc && !self.prev_esc_down;
        self.prev_esc_down = esc;
        if esc_edge {
            let composer_focused = ctx.memory(|m| m.has_focus(self.composer_id));
            if !composer_focused && (self.working.is_some() || self.voice_state == VoiceState::Listening || self.voice_state == VoiceState::Starting) {
                if let Some(last) = self.last_esc_press {
                    if now.duration_since(last) <= DOUBLE_ESC_WINDOW {
                        self.stop_all(ctx, "Stopped. Voice and desktop actions are off.");
                        return;
                    }
                }
                self.last_esc_press = Some(now);
                self.esc_hint_until = Some(now + Duration::from_millis(1600));
                self.set_activity(ActivityKind::Warn, "Press Esc again to stop.");
            }
        }
    }

    fn poll_screenshot(&mut self, ctx: &Context) {
        let Some(shot) = self.screenshot.as_mut() else {
            return;
        };
        shot.frames = shot.frames.saturating_add(1);

        let mut captured: Option<(usize, usize, Vec<u8>)> = None;
        ctx.input(|input| {
            for event in &input.raw.events {
                if let egui::Event::Screenshot { image, .. } = event {
                    let [w, h] = image.size;
                    captured = Some((w, h, image.as_raw().to_vec()));
                }
            }
        });
        if let Some((w, h, raw)) = captured {
            let _ = fs::create_dir_all(shot.path.parent().unwrap_or_else(|| std::path::Path::new(".")));
            let result = image::save_buffer(&shot.path, &raw, w as u32, h as u32, image::ColorType::Rgba8);
            let elapsed = shot.started.elapsed().as_secs_f32();
            let log = match &result {
                Ok(()) => format!(
                    "saved screenshot path={} frames={} size={}x{} elapsed={:.2}s requested={}\n",
                    shot.path.display(),
                    shot.frames,
                    w,
                    h,
                    elapsed,
                    shot.requested
                ),
                Err(e) => format!("ERROR saving screenshot path={}: {e}\n", shot.path.display()),
            };
            let _ = fs::write(&shot.log_path, log);
            // Screenshot mode is a one-shot test: exit immediately once written.
            std::process::exit(if result.is_ok() { 0 } else { 2 });
        }

        if !shot.requested && shot.frames >= 112 {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
            shot.requested = true;
        }
        if shot.requested && shot.frames >= 200 {
            let _ = fs::write(
                &shot.log_path,
                format!(
                    "ERROR no screenshot event after {} frames (elapsed {:.2}s)\n",
                    shot.frames,
                    shot.started.elapsed().as_secs_f32()
                ),
            );
            std::process::exit(3);
        }
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    // ------------------------------------------------------------- command actions

    fn start_voice(&mut self, ctx: &Context) {
        if self.voice.is_some()
            || self.live.is_some()
            || self.voice_state == VoiceState::Starting
            || self.voice_state == VoiceState::Listening
        {
            return;
        }
        if self.is_screenshot_mode() {
            return;
        }
        if self.settings.voice_engine == "gemini_live" {
            if self.settings.local_only_mode {
                self.voice_state = VoiceState::Unavailable;
                self.set_activity(
                    ActivityKind::Warn,
                    "Gemini Live is disabled in Local-Only mode. Switch to Parakeet or Windows Speech.",
                );
                return;
            }
            // Clear any prior transient/quota latch when the user explicitly clicks Mic again
            // so a newly pasted API key is always tested directly (no silent fallback!).
            self.live_quota_exhausted_until = None;
            self.voice_state = VoiceState::Starting;
            self.voice_started_at = None;
            self.screen_sched.reset();
            security::reset_kill_switch();
            agent::controller::global().reset_cancel();
            self.set_activity(ActivityKind::Info, format!("Connecting Gemini Live ({}, free-tier)…", self.settings.live_model));
            match GeminiLiveProcess::spawn_with_model(
                ctx.clone(),
                self.settings.mic_device,
                self.settings.gemini_live_max_minutes,
                &self.settings.live_model,
            ) {
                Ok(proc) => {
                    self.live = Some(proc);
                }
                Err(err) => {
                    self.voice_state = VoiceState::Unavailable;
                    self.set_activity(ActivityKind::Error, format!("Gemini Live unavailable — {err}"));
                }
            }
            return;
        }
        self.voice_state = VoiceState::Starting;
        self.voice_started_at = None;
        self.set_activity(ActivityKind::Info, "Starting voice — opening the local Windows speech engine…");
        match voice::spawn(ctx.clone(), &self.settings.voice_engine, self.settings.mic_device) {
            Ok(proc) => {
                self.voice = Some(proc);
            }
            Err(err) => {
                self.voice_state = VoiceState::Unavailable;
                self.set_activity(ActivityKind::Error, format!("Voice unavailable — {err}"));
            }
        }
    }

    fn stop_voice_internal(&mut self) {
        if let Some(mut proc) = self.voice.take() {
            proc.stop();
        }
        if let Some(mut live) = self.live.take() {
            live.shutdown();
        }
        self.voice_state = VoiceState::Off;
        self.voice_started_at = None;
        self.live_speaking_state = false;
        self.live_in_buf.clear();
        self.live_in_updated_at = None;
        self.live_out_buf.clear();
        self.live_out_updated_at = None;
        self.mic_audio.clear();
        self.tts_audio.clear();
    }

    fn stop_all(&mut self, ctx: &Context, message: &str) {
        security::engage_kill_switch();
        agent::controller::global().trigger_cancel();
        execution::global().cancel_all("Emergency stop");
        self.screen_sched.exit_precision_mode();
        cursor_overlay::send(cursor_overlay::CursorCmd::CancelAndHide);
        if let Some(tts) = self.tts.as_mut() {
            tts.stop();
        }
        self.pending_confirm = None;
        self.stop_voice_internal();
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(pause) = self.active_pause.take() {
            pause.store(false, Ordering::Relaxed);
        }
        if let Some(id) = self.working.take() {
            self.working_since = None;
            if let Some(task) = self.tasks.iter_mut().find(|t| t.id == id) {
                if task.status == TaskStatus::Working {
                    task.status = TaskStatus::Stopped;
                    task.log.push(format!("{}  ■ Stopped by you.", now_label()));
                }
            }
        }
        self.last_cancelled_at = Some(Instant::now());
        self.last_completed_at = None;
        self.last_error_at = None;
        crate::task_state::global().cancel(self.working, message);
        self.last_auth_stage_at = Some(Instant::now());
        self.hud_msg.clear_active_transient();
        self.last_esc_press = None;
        self.esc_hint_until = None;
        engine::play_cue("stop");
        self.set_activity(ActivityKind::Warn, message);
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        self.save_tasks();
    }

    fn stop_and_minimize(&mut self, ctx: &Context) {
        self.stop_voice_internal();
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(pause) = self.active_pause.take() {
            pause.store(false, Ordering::Relaxed);
        }
        if let Some(id) = self.working.take() {
            self.working_since = None;
            if let Some(task) = self.tasks.iter_mut().find(|t| t.id == id) {
                if task.status == TaskStatus::Working {
                    task.status = TaskStatus::Stopped;
                    task.log.push(format!("{}  ■ Stopped when the composer was hidden.", now_label()));
                }
            }
        }
        self.save_tasks();
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
    }

    fn submit_draft(&mut self, ctx: &Context) {
        let raw = self.draft.trim().to_string();
        if raw.is_empty() {
            return;
        }
        // Reset global kill latch only when the user explicitly submits a new command.
        security::reset_kill_switch();

        // Explicit confirmation gate for higher-risk / destructive commands.
        let low_raw = raw.to_lowercase();
        let confirmed_exec = if let Some(pending) = self.pending_confirm.clone() {
            if matches!(low_raw.as_str(), "confirm" | "yes" | "proceed" | "do it") {
                self.pending_confirm = None;
                Some(pending)
            } else if matches!(low_raw.as_str(), "cancel" | "no" | "never mind") {
                self.pending_confirm = None;
                self.draft.clear();
                self.set_activity(ActivityKind::Info, "Cancelled risky action.");
                return;
            } else {
                self.pending_confirm = None;
                None
            }
        } else {
            None
        };
        let raw = confirmed_exec.unwrap_or(raw);
        if self.settings.confirm_risky_actions
            && self.pending_confirm.is_none()
            && !matches!(low_raw.as_str(), "confirm" | "yes" | "proceed" | "do it")
            && security::classify_command_risk(&raw) == PermissionLevel::ConfirmRequired
        {
            self.pending_confirm = Some(raw.clone());
            self.draft.clear();
            let msg = format!("Confirm risky action “{}”? Say or type 'confirm' to proceed, or 'cancel'.", truncate_chars(&raw, 40));
            self.set_hud_message(
                msg.clone(),
                "Safety Gate",
                MessageSource::System,
                MessagePriority::High,
                Some(hud::SYSTEM_MSG_TTL),
                true,
            );
            self.set_activity(ActivityKind::Warn, msg);
            return;
        }

        // New user request resets stale error/completion indicators cleanly.
        self.last_error_at = None;
        self.last_completed_at = None;
        self.last_cancelled_at = None;

        // 10-category router: instant local math & greetings (zero cloud calls!).
        let routed = router::route(&raw);
        if routed.category == IntentCategory::Mathematics || (routed.category == IntentCategory::Conversation && routed.local_reply.is_some()) {
            if let Some(reply) = routed.local_reply {
                self.draft.clear();
                self.set_hud_message(
                    reply.clone(),
                    "SkyDesk",
                    MessageSource::Runtime,
                    MessagePriority::Normal,
                    Some(hud::RUNTIME_MSG_TTL),
                    true,
                );
                self.last_completed_at = Some(Instant::now());
                self.set_activity(ActivityKind::Success, reply.clone());
                if self.settings.tts_enabled {
                    if self.tts.is_none() {
                        self.tts = voice::LocalTts::spawn();
                    }
                    if let Some(tts) = self.tts.as_mut() {
                        tts.speak(&reply);
                    }
                }
                return;
            }
        }

        let action = routed.action;
        if action == Action::Stop {
            self.draft.clear();
            self.stop_all(ctx, "Stopped.");
            return;
        }
        if action == Action::Listen {
            self.draft.clear();
            self.start_voice(ctx);
            return;
        }
        // Mid-task steering / interruption: cancel active runtime, controller & DAG workers,
        // preserve session memory, and re-synchronize live desktop state before replanning!
        let had_active = self.working.is_some()
            || crate::task_state::global().current_stage().is_executing()
            || execution::global().active_task().is_some();
        if had_active {
            agent::controller::global().trigger_cancel();
            execution::global().cancel_all("Redirected to new instruction");
            self.live_intent.reset();
            crate::task_state::global().cancel(self.working, "Interrupted by new instruction");
            let _ = crate::desktop_state::sync_now("interrupt_reassess");
            self.last_auth_stage_at = Some(Instant::now());
            agent::controller::global().reset_cancel();
        }
        if let Some(old_id) = self.working.take() {
            if let Some(cancel) = self.active_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            self.working_since = None;
            if let Some(old) = self.tasks.iter_mut().find(|t| t.id == old_id) {
                if old.status == TaskStatus::Working {
                    old.status = TaskStatus::Stopped;
                    old.log.push(format!("{}  ↷ Steered to a new command.", now_label()));
                }
            }
        }

        let id = self.next_task_id;
        self.next_task_id += 1;
        let title = action.title();
        let prompt = raw.clone();
        let mut log = Vec::new();
        log.push(format!("{}  • You: {raw}", now_label()));
        if !self.settings.custom_instructions.trim().is_empty() {
            log.push(format!(
                "{}  • Custom instructions on file: {}",
                now_label(),
                truncate_chars(self.settings.custom_instructions.trim(), 80)
            ));
        }
        self.tasks.push(TaskRecord {
            id,
            title: title.clone(),
            prompt: prompt.clone(),
            status: TaskStatus::Working,
            time: now_label(),
            log,
            notes: Vec::new(),
        });
        if self.tasks.len() > 40 {
            self.tasks.drain(1..2);
        }
        let idx = self.tasks.len() - 1;
        self.selected_task = idx;
        self.draft.clear();
        self.last_submit = Some(Instant::now());
        self.show_settings = false;
        self.notes_dir = "Tasks".to_string();

        if action.is_direct() {
            let (kind, message) = match &action {
                Action::Note(note) => {
                    if let Some(t) = self.tasks.last_mut() {
                        t.notes.push(note.clone());
                        t.log.push(format!("{}  ✓ Saved to task notes.", now_label()));
                        t.status = TaskStatus::Done;
                    }
                    (ActivityKind::Success, format!("Note saved: {note}"))
                }
                Action::ClearNotes => {
                    if let Some(t) = self.tasks.last_mut() {
                        t.notes.clear();
                        t.log.push(format!("{}  ✓ Cleared the notes for this task.", now_label()));
                        t.status = TaskStatus::Done;
                    }
                    (ActivityKind::Success, "Cleared the notes for this task.".to_string())
                }
                Action::Help => {
                    let help = engine::help_text().to_string();
                    if let Some(t) = self.tasks.last_mut() {
                        t.log.push(format!("{}  ✓ {help}", now_label()));
                        t.status = TaskStatus::Done;
                    }
                    (ActivityKind::Info, help)
                }
                Action::ShowText(msg) => {
                    self.set_hud_message(
                        msg.clone(),
                        "Screen Message",
                        MessageSource::UserCaption,
                        MessagePriority::High,
                        None,
                        true,
                    );
                    if let Some(t) = self.tasks.last_mut() {
                        t.log.push(format!("{}  ✓ Shown on screen: {msg}", now_label()));
                        t.status = TaskStatus::Done;
                    }
                    (ActivityKind::Success, format!("Showing on screen: {msg}"))
                }
                Action::Unknown(original) => {
                    if ai::is_enabled(&self.settings) {
                        let turn_id = diagnostics::new_turn_id();
                        let history = self.conversations.active().context_turns(16);
                        self.conversations.record_user(original, Some(id));
                        self.conversations.save();

                        let tx = self.engine_tx.clone();
                        let ctx2 = ctx.clone();
                        let cfg = self.settings.clone();
                        let prompt_text = original.clone();
                        let cancel = Arc::new(AtomicBool::new(false));
                        let pause = Arc::new(AtomicBool::new(false));
                        self.active_cancel = Some(cancel.clone());
                        self.active_pause = Some(pause.clone());
                        self.working = Some(id);
                        self.working_since = Some(Instant::now());
                        let immediate_ack = crate::task_state::contextual_ack(
                            &prompt_text,
                            crate::task_state::ExecutionStage::Understanding,
                        );
                        self.set_hud_message(
                            immediate_ack.clone(),
                            "SkyDesk · Understanding",
                            MessageSource::Runtime,
                            MessagePriority::Normal,
                            Some(hud::RUNTIME_MSG_TTL),
                            true,
                        );
                        self.set_activity(ActivityKind::Info, immediate_ack);
                        self.save_tasks();
                        thread::spawn(move || {
                            agent::runtime::run_parallel_turn(
                                turn_id,
                                prompt_text,
                                history,
                                cfg,
                                cancel,
                                pause,
                                crate::task_state::global(),
                                move |ev| {
                                    match ev {
                                        agent::runtime::AgentEvent::Status(s) => {
                                            let _ = tx.send(EngineMsg::Log { task_id: id, line: s });
                                        }
                                        agent::runtime::AgentEvent::Stage { stage, detail } => {
                                            let _ = tx.send(EngineMsg::Stage { task_id: id, stage, detail });
                                        }
                                        agent::runtime::AgentEvent::Progress { text, stage } => {
                                            let _ = tx.send(EngineMsg::Progress { task_id: id, text, stage });
                                        }
                                        agent::runtime::AgentEvent::LedgerUpdated(ledger) => {
                                            let _ = tx.send(EngineMsg::LedgerUpdated(ledger));
                                        }
                                        agent::runtime::AgentEvent::ToolStarted { name, args } => {
                                            let _ = tx.send(EngineMsg::Log {
                                                task_id: id,
                                                line: format!("→ Tool `{name}` {args}"),
                                            });
                                        }
                                        agent::runtime::AgentEvent::ToolFinished(res) => {
                                            let _ = tx.send(EngineMsg::Log {
                                                task_id: id,
                                                line: format!(
                                                    "{} Tool `{}` ({}, {}ms): {}",
                                                    if res.ok { "✓" } else { "!" },
                                                    res.name,
                                                    if res.verified { "verified" } else { "unverified" },
                                                    res.elapsed_ms,
                                                    truncate_chars(&res.output, 140)
                                                ),
                                            });
                                        }
                                        agent::runtime::AgentEvent::AwaitingConfirm { call, reason } => {
                                            let _ = tx.send(EngineMsg::Failed {
                                                task_id: id,
                                                error: format!("{reason} (tool `{}`)", call.name),
                                                restore: false,
                                            });
                                        }
                                        agent::runtime::AgentEvent::Finished { reply, provider, items } => {
                                            let _ = tx.send(EngineMsg::AgentFinished {
                                                task_id: id,
                                                reply,
                                                provider,
                                                items,
                                            });
                                        }
                                        agent::runtime::AgentEvent::Cancelled(msg) => {
                                            let _ = tx.send(EngineMsg::Cancelled {
                                                task_id: id,
                                                message: msg,
                                            });
                                        }
                                        agent::runtime::AgentEvent::Failed(err) => {
                                            let _ = tx.send(EngineMsg::Failed {
                                                task_id: id,
                                                error: err,
                                                restore: false,
                                            });
                                        }
                                    }
                                    ctx2.request_repaint();
                                },
                            );
                        });
                        return;
                    }
                    let msg = format!(
                        "I couldn't map “{}” locally. Turn on a free AI brain in Settings (Groq / Gemini / Ollama) or try: open notepad, what is 2+2, show hello, screenshot, help.",
                        truncate_chars(original, 44)
                    );
                    if let Some(t) = self.tasks.last_mut() {
                        t.log.push(format!("{}  ! {msg}", now_label()));
                        t.status = TaskStatus::Failed;
                    }
                    (ActivityKind::Warn, msg)
                }
                _ => (ActivityKind::Info, "Done.".to_string()),
            };
            self.set_activity(kind, message);
            self.save_tasks();
            return;
        }

        // Never hide the window with ViewportCommand::Visible(false) — on Windows/winit
        // hiding stops the UI update loop so completion messages can never be drained.
        // Instead, stay visible as the tiny top-center pill just like Skydive!
        let hide = false;
        self.working = Some(id);
        self.working_since = Some(Instant::now());
        self.set_activity(ActivityKind::Info, action.title());
        if action.needs_desktop_focus() && !self.is_screenshot_mode() && !self.compact_hud {
            self.set_compact_hud(ctx, true);
        }
        if let Some(t) = self.tasks.last_mut() {
            t.log.push(format!("{}  • Running…", now_label()));
        }
        self.save_tasks();

        if let Action::InspectScreen(prompt_text) = &action {
            let tx = self.engine_tx.clone();
            let ctx2 = ctx.clone();
            let cfg = self.settings.clone();
            let prompt = prompt_text.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            self.active_cancel = Some(cancel.clone());
            self.working = Some(id);
            self.working_since = Some(Instant::now());
            self.set_activity(ActivityKind::Info, "Capturing screen…");
            self.save_tasks();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(120));
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(EngineMsg::Cancelled {
                        task_id: id,
                        message: "Cancelled before screenshot analysis.".to_string(),
                    });
                    ctx2.request_repaint();
                    return;
                }
                match engine::take_screenshot() {
                    Ok((path, _)) => {
                        let _ = tx.send(EngineMsg::Log {
                            task_id: id,
                            line: format!("Captured {}", path.display()),
                        });
                        ctx2.request_repaint();
                        if !ai::has_vision_capability(&cfg) {
                            let _ = tx.send(EngineMsg::Done {
                                task_id: id,
                                result: format!(
                                    "Saved screenshot to {}. No vision-capable model is configured (text-only providers like Groq cannot inspect images). Add a free Google AI Studio (Gemini) key in Settings, or run local Ollama with a vision model like qwen3-vl:2b.",
                                    path.display()
                                ),
                                restore: false,
                            });
                            ctx2.request_repaint();
                            return;
                        }
                        match ai::ask_with_image(&prompt, &path, &cfg) {
                            Ok(plan) => {
                                let mut final_cmd = plan.command.clone();
                                if plan.command.eq_ignore_ascii_case("click_at") {
                                    if let (Some(nx), Some(ny)) = (plan.x, plan.y) {
                                        match win::norm_to_screen(nx, ny, plan.confidence) {
                                            Ok((px, py)) => final_cmd = format!("click at {px},{py}"),
                                            Err(err) => {
                                                let _ = tx.send(EngineMsg::Failed { task_id: id, error: err, restore: false });
                                                ctx2.request_repaint();
                                                return;
                                            }
                                        }
                                    }
                                }
                                let _ = tx.send(EngineMsg::AiReply {
                                    task_id: id,
                                    reply: plan.reply,
                                    command: final_cmd,
                                });
                            }
                            Err(error) => {
                                let _ = tx.send(EngineMsg::Failed { task_id: id, error, restore: false });
                            }
                        }
                        ctx2.request_repaint();
                    }
                    Err(error) => {
                        let _ = tx.send(EngineMsg::Failed { task_id: id, error, restore: false });
                        ctx2.request_repaint();
                    }
                }
            });
            return;
        }

        let chain = engine::parse_chain(&raw);
        let actions_to_run = if chain.len() > 1 { chain } else { vec![action.clone()] };

        let tx = self.engine_tx.clone();
        let ctx2 = ctx.clone();
        let cursor_speed = self.settings.cursor_speed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        let restore = hide;
        thread::spawn(move || {
            if actions_to_run.iter().any(|a| a.needs_desktop_focus()) {
                // Give the window manager time to hand focus back to the app beneath us.
                thread::sleep(Duration::from_millis(360));
            }
            let mut last_result = String::new();
            for (step_idx, step_action) in actions_to_run.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let mut log_fn = |line: String| {
                    let _ = tx.send(EngineMsg::Log { task_id: id, line });
                    ctx2.request_repaint();
                };
                match engine::execute_cancellable(step_action, &cursor_speed, Some(&cancel), &mut log_fn) {
                    Ok(res) => {
                        last_result = res.clone();
                        if actions_to_run.len() > 1 {
                            let _ = tx.send(EngineMsg::Log {
                                task_id: id,
                                line: format!("Step {}/{}: {res}", step_idx + 1, actions_to_run.len()),
                            });
                            ctx2.request_repaint();
                            if step_idx + 1 < actions_to_run.len() {
                                thread::sleep(Duration::from_millis(450));
                            }
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(EngineMsg::Failed { task_id: id, error, restore });
                        ctx2.request_repaint();
                        return;
                    }
                }
            }
            let _ = tx.send(EngineMsg::Done { task_id: id, result: last_result, restore });
            ctx2.request_repaint();
        });
    }

    fn save_feedback(&mut self, ctx: &Context) {
        let text = self.feedback_text.trim().to_string();
        if text.is_empty() {
            self.feedback_saved = Some("Write a few words first.".to_string());
            return;
        }
        let dir = settings::data_dir();
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(format!("feedback-{}.txt", epoch_millis()));
        let body = format!("SkyDesk feedback\n{}\n\n{}\n", now_label(), text);
        match fs::write(&path, &body) {
            Ok(()) => {
                ctx.copy_text(body);
                self.feedback_saved = Some(format!("Saved to {} (also copied to clipboard).", path.display()));
                self.set_activity(ActivityKind::Success, format!("Feedback saved locally to {}.", path.display()));
                self.feedback_text.clear();
            }
            Err(e) => {
                self.feedback_saved = Some(format!("Could not save feedback: {e}"));
            }
        }
    }

    // ------------------------------------------------------------------- rendering

    fn caption_banner(&mut self, ui: &mut Ui) {
        // Real one-time Approve / Deny banner whenever a consequential action awaits user consent.
        if let Some(pending) = self.approvals.active().cloned() {
            let width = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::hover());
            let p = ui.painter().clone();
            p.rect_filled(rect, 12.0, rgba(0xFF, 0xF7, 0xED, 248));
            p.rect_stroke(rect, 12.0, Stroke::new(1.2_f32, rgba(0xD9, 0x77, 0x06, 160)), StrokeKind::Inside);
            let title = format!("APPROVAL NEEDED ({}) · {}s left", pending.id, pending.remaining_secs());
            p.text(rect.left_top() + Vec2::new(12.0, 6.0), Align2::LEFT_TOP, title, font_semibold(9.5), WARN_AMBER);
            let desc = truncate_to_width(&p, &format!("{} — {}", pending.call.name, pending.reason), font_prop(11.0), rect.width() - 165.0);
            p.text(rect.left_top() + Vec2::new(12.0, 22.0), Align2::LEFT_TOP, desc, font_prop(11.0), TEXT);

            let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 148.0, rect.center().y - 12.0), Vec2::new(70.0, 24.0));
            let deny_rect = Rect::from_min_size(Pos2::new(rect.right() - 72.0, rect.center().y - 12.0), Vec2::new(60.0, 24.0));
            let approve_resp = ui.interact(btn_rect, Id::new("approve_pending_btn"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let deny_resp = ui.interact(deny_rect, Id::new("deny_pending_btn"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            p.rect_filled(btn_rect, 8.0, if approve_resp.hovered() { ACCENT_HOVER } else { ACCENT });
            p.text(btn_rect.center(), Align2::CENTER_CENTER, "Approve", font_semibold(11.0), ACTION_TEXT);
            p.rect_filled(deny_rect, 8.0, if deny_resp.hovered() { ink_a(32) } else { ink_a(18) });
            p.text(deny_rect.center(), Align2::CENTER_CENTER, "Deny", font_prop(11.0), TEXT);
            if approve_resp.clicked() {
                if let Some(consumed) = self.approvals.consume_approve(&pending.id) {
                    self.execute_approved_call(ui.ctx(), consumed);
                }
            }
            if deny_resp.clicked() {
                let _ = self.approvals.deny(&pending.id);
                self.set_activity(ActivityKind::Info, format!("Denied action {} ({}).", pending.id, pending.call.name));
            }
            ui.add_space(4.0);
        }
        let now = Instant::now();
        self.hud_msg.expire(now);
        let Some(entry) = self.hud_msg.get(now).cloned() else {
            return;
        };
        let text = entry.text;
        let width = ui.available_width();
        let height = 46.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let p = ui.painter().clone();
        p.rect_filled(rect, 13.0, rgba(0xEA, 0xF5, 0xFF, 245));
        p.rect_stroke(rect, 13.0, Stroke::new(1.0_f32, rgba(45, 134, 247, 110)), StrokeKind::Inside);

        let sender = entry.sender.to_uppercase();
        p.text(
            rect.left_top() + Vec2::new(12.0, 7.0),
            Align2::LEFT_TOP,
            sender,
            font_semibold(9.5),
            ACCENT,
        );
        let msg = truncate_to_width(&p, &text, font_semibold(13.0), rect.width() - 48.0);
        p.text(
            rect.left_top() + Vec2::new(12.0, 22.0),
            Align2::LEFT_TOP,
            msg,
            font_semibold(13.0),
            TEXT,
        );

        let close_rect = Rect::from_center_size(
            Pos2::new(rect.right() - 18.0, rect.center().y),
            Vec2::new(22.0, 22.0),
        );
        let close_resp = ui
            .interact(close_rect, Id::new("caption_close"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Dismiss on-screen caption");
        if close_resp.hovered() {
            p.circle_filled(close_rect.center(), 10.0, ink_a(18));
        }
        paint_close_x(&p, close_rect.center(), TEXT_SECONDARY);
        if close_resp.clicked() {
            self.hud_msg.dismiss();
            self.msg_layout_cache.clear();
        }
        ui.add_space(4.0);
    }

    fn set_compact_hud(&mut self, ctx: &Context, compact: bool) {
        if self.compact_hud == compact {
            return;
        }
        self.compact_hud = compact;
        self.last_compact_size = None;
        if compact {
            self.show_settings = false;
            self.menu = None;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(COMPACT_W, COMPACT_H)));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(WINDOW_W, WINDOW_H)));
        }
        #[cfg(windows)]
        {
            let _ = win::remove_dwm_border_for_pid();
        }
    }

    fn compute_hud_presentation(&mut self, now: Instant) -> HudPresentation {
        let auth = crate::task_state::global().snapshot();
        if auth.revision != self.last_auth_rev {
            self.last_auth_rev = auth.revision;
            self.last_auth_stage_at = Some(now);
        }
        let inputs = HudInputs {
            now,
            runtime_working: self.working.is_some(),
            active_task_title: self
                .active_task_index()
                .and_then(|i| self.tasks.get(i))
                .map(|tk| tk.title.clone()),
            last_completed_at: self.last_completed_at,
            last_cancelled_at: self.last_cancelled_at,
            last_error_at: self.last_error_at,
            voice_starting: self.voice_state == VoiceState::Starting,
            voice_listening: self.voice_state == VoiceState::Listening,
            voice_unavailable: self.voice_state == VoiceState::Unavailable,
            live_in_active: !self.live_in_buf.trim().is_empty(),
            live_in_updated_at: self.live_in_updated_at,
            live_out_active: !self.live_out_buf.trim().is_empty(),
            live_out_updated_at: self.live_out_updated_at,
            live_state_speaking: self.live_speaking_state,
            tts_enabled: self.settings.tts_enabled,
            local_tts_speaking: self.tts.as_ref().is_some_and(|t| t.speaking),
            screen_live_active: self.screen_live_active,
            mic_rms: self.mic_audio.fresh(now),
            tts_rms: self.tts_audio.fresh(now),
            authoritative_stage: Some(auth.stage),
            authoritative_detail: if auth.detail.is_empty() { None } else { Some(auth.detail) },
            authoritative_updated_at: self.last_auth_stage_at,
            shot_override: self.shot_orb_override,
        };
        HudPresentation::compute(&inputs, &self.hud_msg)
    }

    fn current_work_area_logical(&self, ctx: &Context) -> (f32, f32) {
        let ppp = ctx.pixels_per_point().max(1.0);
        #[cfg(windows)]
        {
            let mons = screen_perception::list_monitor_work_areas();
            let chosen = mons.iter().find(|(_, _, primary)| *primary).or_else(|| mons.first());
            if let Some((_, [l, t, r, b], _)) = chosen {
                return (((r - l) as f32 / ppp).max(320.0), ((b - t) as f32 / ppp).max(240.0));
            }
        }
        let (sw, sh) = win::screen_size();
        ((sw as f32 / ppp).max(320.0), (sh as f32 / ppp).max(240.0))
    }

    fn render_compact_hud(&mut self, ui: &mut Ui, ctx: &Context, t: f32, pres: &HudPresentation) {
        let tokens = HudTokens::COMPACT;
        let real_audio = if pres.state == OrbState::Listening {
            pres.mic_audio_level
        } else if pres.state == OrbState::Speaking {
            pres.tts_audio_level
        } else {
            None
        };
        self.orb_ctrl.update_real_audio(t, pres.state, real_audio);

        let p = ui.painter().clone();
        let lbl_font = font_semibold(11.8);
        let sub_font = font_prop(9.8);
        let lw = text_width(&p, pres.label, lbl_font.clone());
        let sw = pres
            .sub_label
            .as_ref()
            .map(|s| text_width(&p, &smart_shorten_words(s, 34), sub_font.clone()))
            .unwrap_or(0.0);
        let pill_content_w = lw.max(sw);

        let work_area = self.current_work_area_logical(ctx);
        let max_msg_w = (tokens.msg_max_w - tokens.msg_pad_x * 2.0)
            .min((work_area.0 - tokens.outer_pad_x * 2.0 - tokens.msg_pad_x * 2.0).max(120.0))
            .max(120.0);
        let msg_font = font_prop(tokens.msg_font_size);

        // Adaptive contrast matched against desktop behind the compact HUD.
        let (bg_col, fg_col, rim_col, muted_fg) = if self.subtitle_dark_theme {
            (
                rgba(0x12, 0x1A, 0x28, 228),
                rgba(0xF3, 0xF7, 0xFC, 255),
                white_a(34),
                rgba(0xB4, 0xC6, 0xE2, 240),
            )
        } else {
            (
                rgba(0xF7, 0xFA, 0xFE, 238),
                TEXT,
                white_a(235),
                TEXT_SECONDARY,
            )
        };

        let max_lines = if pres.message_expanded {
            tokens.msg_expanded_max_lines
        } else {
            tokens.msg_max_lines
        };

        let msg_layout = pres.message.as_ref().map(|text| {
            let (galley, total_lines, clipped) =
                self.msg_layout_cache.layout(&p, text, msg_font.clone(), fg_col, max_msg_w, max_lines);
            (galley, total_lines, clipped)
        });
        let show_expand = msg_layout
            .as_ref()
            .is_some_and(|(_, total, clipped)| *clipped || (pres.message_expanded && *total > tokens.msg_max_lines));
        let show_dismiss = msg_layout.is_some() && pres.message_dismissible;
        let measured_msg_size = msg_layout.as_ref().map(|(g, _, _)| g.size());

        let layout = HudLayout::compute(
            tokens,
            pres,
            pill_content_w,
            measured_msg_size,
            show_expand,
            show_dismiss,
            work_area,
        );

        // Content-aware dynamic window resize (sent ONLY when changed > 1.5 px, never steals focus).
        let need_resize = self
            .last_compact_size
            .map(|prev| (prev - layout.window_size).abs().max_elem() > 1.5)
            .unwrap_or(true);
        if need_resize {
            self.last_compact_size = Some(layout.window_size);
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(layout.window_size));
        }

        let full = ui.max_rect();
        // Shift horizontally to stay centered if the OS window hasn't finished resizing for a frame.
        let offset_x = (full.width() - layout.window_size.x) * 0.5;
        let shift = Vec2::new(offset_x, 0.0);

        let drag_resp = ui.interact(full, Id::new("compact_drag"), Sense::drag());
        if drag_resp.drag_started() && !self.is_screenshot_mode() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        // 1. Optional "Screen live" badge strictly when real frame streaming is active.
        if let Some(br) = layout.badge_rect.map(|r| r.translate(shift)) {
            let badge_txt = "● Screen live";
            let b_font = font_semibold(9.5);
            let bw = text_width(&p, badge_txt, b_font.clone()) + 14.0;
            let badge_r = Rect::from_center_size(br.center(), Vec2::new(bw, br.height()));
            p.rect_filled(badge_r, 8.0, rgba(0xD1, 0x3F, 0x4B, 224));
            p.text(badge_r.center(), Align2::CENTER_CENTER, badge_txt, b_font, WHITE);
        }

        // 2. Refined cloud-blossom orb (centralized tokens, real audio-reactive animation).
        let orb_center = layout.orb_center + shift;
        paint_orb_controlled(&p, orb_center, tokens.orb.base_diameter, &self.orb_ctrl, t);

        let orb_resp = ui
            .interact(layout.orb_hit_rect.translate(shift), Id::new("hero_orb"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if pres.state.is_active() { "Stop" } else { "Speak to SkyDesk" });
        let orb_clicked = orb_resp.clicked();

        // 3. Unified translucent status pill anchored beneath the orb.
        let pill_rect = layout.pill_rect.translate(shift);
        let pill_resp = ui.interact(pill_rect, Id::new("task_pill"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let stop_resp = layout.stop_rect.map(|r| {
            let sr = r.translate(shift);
            (
                sr,
                ui.interact(sr, Id::new("pill_stop"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Stop SkyDesk"),
            )
        });
        let stop_clicked = stop_resp.as_ref().map(|(_, r)| r.clicked()).unwrap_or(false);
        let pill_clicked = pill_resp.clicked() && !stop_clicked;

        let pill_radius = pill_rect.height() * 0.5;
        p.rect_filled(pill_rect.translate(Vec2::new(0.0, 2.5)).expand(1.5), pill_radius + 1.5, shadow_a(9));
        p.rect_filled(pill_rect.translate(Vec2::new(0.0, 1.0)), pill_radius, shadow_a(14));
        p.rect_filled(
            pill_rect,
            pill_radius,
            if pill_resp.hovered() { rgba(255, 255, 255, 248) } else { rgba(249, 252, 255, 234) },
        );
        p.rect_stroke(pill_rect, pill_radius, Stroke::new(1.0_f32, white_a(230)), StrokeKind::Inside);

        let text_col = match pres.state {
            OrbState::Error | OrbState::Failed => ERROR_RED,
            OrbState::Success => OK_GREEN,
            OrbState::Recovering => WARN_AMBER,
            OrbState::Cancelled => TEXT_SECONDARY,
            _ => TEXT,
        };
        let has_right = pres.show_stop || pres.show_working_ring;
        let text_x = if has_right { pill_rect.left() + 13.0 } else { pill_rect.center().x };
        let align = if has_right { Align2::LEFT_CENTER } else { Align2::CENTER_CENTER };
        if let Some(sub) = &pres.sub_label {
            let shown_sub = smart_shorten_words(sub, 34);
            p.text(Pos2::new(text_x, pill_rect.top() + 11.0), align, pres.label, lbl_font, text_col);
            p.text(Pos2::new(text_x, pill_rect.bottom() - 10.0), align, shown_sub, sub_font, TEXT_SECONDARY);
        } else {
            p.text(Pos2::new(text_x, pill_rect.center().y), align, pres.label, lbl_font, text_col);
        }

        if let Some((sr, resp)) = stop_resp.as_ref() {
            if pres.show_stop {
                paint_stop_button(&p, sr.center(), 17.0, resp.hovered(), resp.is_pointer_button_down_on());
            } else if pres.show_working_ring {
                if self.orb_ctrl.reduced_motion {
                    p.circle_filled(sr.center(), 3.8, ACCENT);
                } else {
                    paint_step_ring(&p, sr.center(), 5.8, t, ACCENT);
                }
            }
        }

        // 4. Dynamic 1-to-3-line word-wrapped message capsule (expandable up to 8 lines, dismissible).
        if let (Some(mr_raw), Some((galley, _, _))) = (layout.message_rect, msg_layout) {
            let cap_rect = mr_raw.translate(shift);
            if !self.is_screenshot_mode()
                && self.last_lum_sample.map(|s| s.elapsed() > Duration::from_millis(600)).unwrap_or(true)
            {
                let sx = cap_rect.left().round() as i32;
                let sy = (cap_rect.bottom() + 4.0).round() as i32;
                if let Some(lum) = win::sample_rect_luminance(sx.max(0), sy.max(0), cap_rect.width() as i32, 24) {
                    if lum < 110.0 {
                        self.subtitle_dark_theme = false;
                    } else if lum > 146.0 {
                        self.subtitle_dark_theme = true;
                    }
                }
                self.last_lum_sample = Some(Instant::now());
            }

            let radius = 12.0_f32;
            p.rect_filled(cap_rect.translate(Vec2::new(0.0, 2.5)).expand(1.5), radius + 1.5, shadow_a(10));
            p.rect_filled(cap_rect.translate(Vec2::new(0.0, 1.0)), radius, shadow_a(14));
            p.rect_filled(cap_rect, radius, bg_col);
            p.rect_stroke(cap_rect, radius, Stroke::new(1.0_f32, rim_col), StrokeKind::Inside);

            let text_area_top = cap_rect.top() + tokens.msg_pad_y;
            let inline_dismiss = layout.dismiss_rect.is_some() && layout.expand_rect.is_none();
            let text_cx = if inline_dismiss {
                cap_rect.center().x - 10.0
            } else {
                cap_rect.center().x
            };
            let draw_pos = Pos2::new(text_cx, text_area_top);
            p.galley(draw_pos, galley, fg_col);

            if let Some(er_raw) = layout.expand_rect {
                let er = er_raw.translate(shift);
                let resp = ui.interact(er, Id::new("hud_msg_expand"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                let lbl = if pres.message_expanded { "Show less" } else { "Show more" };
                p.text(
                    Pos2::new(er.left(), er.center().y),
                    Align2::LEFT_CENTER,
                    lbl,
                    font_semibold(9.6),
                    if resp.hovered() { ACCENT_HOVER } else { ACCENT },
                );
                if resp.clicked() {
                    self.hud_msg.toggle_expanded();
                    self.msg_layout_cache.clear();
                }
            }
            if let Some(dr_raw) = layout.dismiss_rect {
                let dr = dr_raw.translate(shift);
                let resp = ui
                    .interact(dr, Id::new("hud_msg_dismiss"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Dismiss message");
                if resp.hovered() {
                    p.circle_filled(dr.center(), 8.0, if self.subtitle_dark_theme { white_a(28) } else { ink_a(18) });
                }
                paint_close_x(&p, dr.center(), muted_fg);
                if resp.clicked() {
                    self.hud_msg.dismiss();
                    self.msg_layout_cache.clear();
                }
            }
        }

        if stop_clicked {
            self.stop_all(ctx, "Stopped. Voice and desktop actions are off.");
        } else if orb_clicked {
            if matches!(self.voice_state, VoiceState::Listening | VoiceState::Starting) {
                self.stop_voice_internal();
                self.set_activity(ActivityKind::Info, "Voice stopped.");
            } else {
                self.start_voice(ctx);
            }
        } else if pill_clicked {
            self.set_compact_hud(ctx, false);
            self.nav_page = NavPage::Home;
            self.show_settings = false;
            self.menu = None;
            self.focus_requested = true;
        }
    }

    fn render_root(&mut self, ui: &mut Ui, ctx: &Context, t: f32, pres: &HudPresentation) {
        if self.compact_hud {
            self.render_compact_hud(ui, ctx, t, pres);
            return;
        }
        let real_audio = if pres.state == OrbState::Listening {
            pres.mic_audio_level
        } else if pres.state == OrbState::Speaking {
            pres.tts_audio_level
        } else {
            None
        };
        self.orb_ctrl.update_real_audio(t, pres.state, real_audio);

        let full = ui.max_rect();
        let bg = ui.interact(full, Id::new("root_bg"), Sense::click());
        if bg.secondary_clicked() {
            self.menu = Some(MenuKind::Main);
            self.menu_just_opened = true;
        }

        let dark = self.settings.dark_mode;
        let root = full.shrink(6.0);
        let p = ui.painter().clone();

        // Restrained layered neutral-blue window shadow.
        p.rect_filled(root.translate(Vec2::new(0.0, 6.0)).expand(5.0), 20.0, shadow_a(16));
        p.rect_filled(root.translate(Vec2::new(0.0, 2.0)).expand(2.0), 18.0, shadow_a(24));

        let (shell_top, shell_bot) = if dark { (DARK_SHELL_TOP, DARK_SHELL_BOT) } else { (SHELL_BG_TOP, SHELL_BG_BOT) };
        let sidebar_bg = if dark { DARK_SIDEBAR } else { SIDEBAR_BG };
        let content_bg = if dark { DARK_CONTENT } else { CONTENT_BG };
        let border_col = if dark { DARK_HAIRLINE } else { HAIRLINE };
        let ink = if dark { DARK_TEXT } else { TEXT };
        let ink_sec = if dark { DARK_TEXT_SEC } else { TEXT_SECONDARY };

        paint_gradient_round_rect(&p, root, 16.0, shell_top, shell_bot);
        p.rect_stroke(root, 16.0, Stroke::new(1.0_f32, if dark { white_a(22) } else { white_a(210) }), StrokeKind::Inside);

        // --- Minimal top title bar (42 px) ---
        let title_rect = Rect::from_min_size(root.left_top(), Vec2::new(root.width(), 42.0));
        ui.scope_builder(
            UiBuilder::new().max_rect(title_rect).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(title_rect.width());
                self.top_bar(ui, ctx, t);
            },
        );
        p.line_segment(
            [Pos2::new(root.left() + 1.0, title_rect.bottom()), Pos2::new(root.right() - 1.0, title_rect.bottom())],
            Stroke::new(1.0_f32, border_col),
        );

        // --- Compact Left Navigation Sidebar (Home, Settings, About) ---
        let nav_w = if root.width() < 700.0 { 118.0 } else { 142.0 };
        let body = Rect::from_min_max(Pos2::new(root.left(), title_rect.bottom()), root.right_bottom());
        let nav_rect = Rect::from_min_max(body.left_top(), Pos2::new(body.left() + nav_w, body.bottom()));
        p.rect_filled(nav_rect, egui::CornerRadius { nw: 0, ne: 0, sw: 16, se: 0 }, fade(sidebar_bg, 0.92));
        p.line_segment(
            [Pos2::new(nav_rect.right(), nav_rect.top()), Pos2::new(nav_rect.right(), nav_rect.bottom() - 1.0)],
            Stroke::new(1.0_f32, border_col),
        );

        // Nav items
        let nav_inner = nav_rect.shrink2(Vec2::new(10.0, 14.0));
        let nav_items: [(NavPage, &str); 3] = [
            (NavPage::Home, "Home"),
            (NavPage::Settings, "Settings"),
            (NavPage::About, "About"),
        ];
        // Keep `show_settings` synced with `nav_page`.
        if self.show_settings && self.nav_page != NavPage::Settings {
            self.nav_page = NavPage::Settings;
        }
        for (i, (page, label)) in nav_items.iter().enumerate() {
            let active = self.nav_page == *page;
            let row_rect = Rect::from_min_size(
                Pos2::new(nav_inner.left(), nav_inner.top() + i as f32 * 40.0),
                Vec2::new(nav_inner.width(), 34.0),
            );
            let resp = ui
                .interact(row_rect, Id::new(("nav_item", i)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if active {
                p.rect_filled(row_rect, 9.0, if dark { rgba(29, 132, 245, 58) } else { ACCENT_SOFT });
            } else if resp.hovered() {
                p.rect_filled(row_rect, 9.0, if dark { white_a(12) } else { ink_a(10) });
            }
            let ic = Pos2::new(row_rect.left() + 18.0, row_rect.center().y);
            let ic_col = if active { ACCENT } else { ink_sec };
            match page {
                NavPage::Home => paint_home_icon(&p, ic, ic_col),
                NavPage::Settings => paint_gear(&p, ic, ic_col),
                NavPage::About => paint_info_icon(&p, ic, ic_col),
            }
            p.text(
                Pos2::new(row_rect.left() + 34.0, row_rect.center().y),
                Align2::LEFT_CENTER,
                *label,
                if active { font_semibold(13.0) } else { font_prop(13.0) },
                if active { if dark { WHITE } else { TEXT } } else { ink_sec },
            );
            if resp.clicked() {
                self.nav_page = *page;
                self.show_settings = *page == NavPage::Settings;
                self.menu = None;
            }
        }

        // Bottom live state pill inside the sidebar.
        let st_dot_col = match self.orb_ctrl.state {
            OrbState::Idle => OK_GREEN,
            OrbState::Listening | OrbState::Understanding | OrbState::Speaking => ACCENT,
            OrbState::Thinking | OrbState::Observing | OrbState::Navigating | OrbState::Working | OrbState::Verifying => CYAN_GLOW,
            OrbState::Waiting | OrbState::Recovering => WARN_AMBER,
            OrbState::Success => OK_GREEN,
            OrbState::Cancelled => TEXT_TERTIARY,
            OrbState::Failed | OrbState::Error => ERROR_RED,
        };
        let st_rect = Rect::from_min_size(
            Pos2::new(nav_inner.left(), nav_rect.bottom() - 40.0),
            Vec2::new(nav_inner.width(), 28.0),
        );
        p.rect_filled(st_rect, 14.0, if dark { white_a(10) } else { white_a(175) });
        p.circle_filled(Pos2::new(st_rect.left() + 13.0, st_rect.center().y), 3.6, st_dot_col);
        p.text(
            Pos2::new(st_rect.left() + 23.0, st_rect.center().y),
            Align2::LEFT_CENTER,
            self.orb_ctrl.state.label(),
            font_prop(11.0),
            ink_sec,
        );

        // --- Right Content Pane ---
        let content = Rect::from_min_max(Pos2::new(nav_rect.right() + 1.0, body.top()), body.right_bottom());
        p.rect_filled(content, egui::CornerRadius { nw: 0, ne: 0, sw: 0, se: 16 }, content_bg);

        match self.nav_page {
            NavPage::Home => {
                let pad = 16.0;
                let composer_h = 84.0;
                let composer_rect = Rect::from_min_max(
                    Pos2::new(content.left() + pad, content.bottom() - pad - composer_h),
                    Pos2::new(content.right() - pad, content.bottom() - pad),
                );
                let feed_top = if let Some(exec_task) = execution::global().active_task() {
                    let bar_rect = Rect::from_min_max(
                        Pos2::new(content.left() + pad, content.top() + 10.0),
                        Pos2::new(content.right() - pad, content.top() + 46.0),
                    );
                    p.rect_filled(bar_rect, 10.0, if dark { rgba(0x1B, 0x2A, 0x42, 235) } else { rgba(0xE8, 0xF3, 0xFF, 240) });
                    p.rect_stroke(bar_rect, 10.0, Stroke::new(1.0_f32, rgba(0x1D, 0x84, 0xF5, 90)), StrokeKind::Inside);
                    let status_txt = truncate_chars(
                        &format!("{} — {}", exec_task.objective, exec_task.concise_status()),
                        62,
                    );
                    p.text(
                        Pos2::new(bar_rect.left() + 12.0, bar_rect.center().y),
                        Align2::LEFT_CENTER,
                        status_txt,
                        font_prop(11.0),
                        ink,
                    );
                    let is_paused = exec_task.state == execution::ExecutionState::Paused
                        || exec_task.state == execution::ExecutionState::NeedsUserInput;
                    let btn_w = 56.0;
                    let cancel_r = Rect::from_center_size(
                        Pos2::new(bar_rect.right() - 36.0, bar_rect.center().y),
                        Vec2::new(btn_w, 22.0),
                    );
                    let pause_r = Rect::from_center_size(
                        Pos2::new(cancel_r.left() - 34.0, bar_rect.center().y),
                        Vec2::new(btn_w, 22.0),
                    );
                    let pr = ui.interact(pause_r, Id::new("exec_pause_resume"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                    p.rect_filled(pause_r, 6.0, if pr.hovered() { ACCENT_HOVER } else { ACCENT });
                    p.text(pause_r.center(), Align2::CENTER_CENTER, if is_paused { "Resume" } else { "Pause" }, font_semibold(10.0), WHITE);
                    if pr.clicked() {
                        if is_paused {
                            let _ = execution::global().resume_task(&exec_task.id, exec_task.state == execution::ExecutionState::NeedsUserInput);
                        } else {
                            let _ = execution::global().pause_task(&exec_task.id);
                        }
                    }
                    let cr = ui.interact(cancel_r, Id::new("exec_cancel"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                    p.rect_filled(cancel_r, 6.0, if cr.hovered() { ERROR_RED } else { rgba(0xD1, 0x3F, 0x4B, 210) });
                    p.text(cancel_r.center(), Align2::CENTER_CENTER, "Cancel", font_semibold(10.0), WHITE);
                    if cr.clicked() {
                        let _ = execution::global().cancel_task(&exec_task.id, "Cancelled from UI");
                    }
                    bar_rect.bottom() + 8.0
                } else {
                    content.top() + 12.0
                };
                let feed_rect = Rect::from_min_max(
                    Pos2::new(content.left() + pad, feed_top),
                    Pos2::new(content.right() - pad, composer_rect.top() - 10.0),
                );
                self.render_activity_timeline(ui, ctx, feed_rect, t, dark, ink, ink_sec, border_col);
                ui.scope_builder(
                    UiBuilder::new().max_rect(composer_rect).layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_width(composer_rect.width());
                        self.composer_card(ui, ctx, t);
                    },
                );
            }
            NavPage::Settings => {
                self.render_settings(ui, ctx, content);
            }
            NavPage::About => {
                self.render_about_page(ui, ctx, content, t, dark, ink, ink_sec, border_col);
            }
        }
    }

    fn render_activity_timeline(
        &mut self,
        ui: &mut Ui,
        _ctx: &Context,
        rect: Rect,
        t: f32,
        dark: bool,
        ink: Color32,
        ink_sec: Color32,
        border_col: Color32,
    ) {
        let card_bg = if dark { DARK_CARD } else { CARD_BG };
        ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)), |ui| {
            ui.set_width(rect.width());
            ScrollArea::vertical()
                .id_salt("home_timeline_scroll")
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let active_task = self.tasks.get(self.selected_task).cloned();
                    if let Some(task) = active_task {
                        let p = ui.painter().clone();
                        // User instruction header (subtle avatar + instruction + timestamp).
                        let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 52.0), Sense::hover());
                        let av_c = Pos2::new(hdr_rect.left() + 20.0, hdr_rect.top() + 22.0);
                        p.circle_filled(av_c, 16.0, if dark { white_a(20) } else { rgba(0xDC, 0xE7, 0xF5, 255) });
                        p.circle_filled(av_c + Vec2::new(0.0, -4.5), 4.6, if dark { DARK_TEXT_SEC } else { rgba(0x6C, 0x82, 0xA4, 255) });
                        p.rect_filled(Rect::from_center_size(av_c + Vec2::new(0.0, 5.5), Vec2::new(14.0, 7.5)), 4.0, if dark { DARK_TEXT_SEC } else { rgba(0x6C, 0x82, 0xA4, 255) });

                        let bubble = Rect::from_min_max(
                            Pos2::new(hdr_rect.left() + 48.0, hdr_rect.top() + 4.0),
                            Pos2::new((hdr_rect.right() - 8.0).min(hdr_rect.left() + 520.0), hdr_rect.bottom() - 4.0),
                        );
                        p.rect_filled(bubble, 12.0, if dark { rgba(29, 132, 245, 32) } else { rgba(0xE8, 0xF0, 0xFA, 235) });
                        let prompt_shown = truncate_to_width(&p, &task.prompt, font_semibold(13.0), bubble.width() - 28.0);
                        p.text(Pos2::new(bubble.left() + 14.0, bubble.top() + 15.0), Align2::LEFT_CENTER, prompt_shown, font_semibold(13.0), ink);
                        p.text(Pos2::new(bubble.left() + 14.0, bubble.bottom() - 10.0), Align2::LEFT_CENTER, &task.time, font_prop(10.0), TEXT_TERTIARY);

                        ui.add_space(10.0);

                        // Chronological assistant activity timeline steps.
                        let mut rows: Vec<(String, &'static str)> = Vec::new();
                        if !self.task_ledger.steps.is_empty() {
                            for s in &self.task_ledger.steps {
                                let kind = match s.status {
                                    agent::ledger::StepStatus::Completed => "done",
                                    agent::ledger::StepStatus::Executing => "working",
                                    agent::ledger::StepStatus::Failed | agent::ledger::StepStatus::Blocked => "error",
                                    agent::ledger::StepStatus::Pending => "pending",
                                };
                                rows.push((s.description.clone(), kind));
                            }
                        } else if !task.log.is_empty() {
                            for (idx, line) in task.log.iter().take(8).enumerate() {
                                let clean = line.trim_start_matches(['•', ' ', '✓', '✗']).trim().to_string();
                                if clean.is_empty() { continue; }
                                let is_last = idx + 1 == task.log.len();
                                let kind = if clean.to_lowercase().contains("fail") || clean.to_lowercase().contains("error") {
                                    "error"
                                } else if is_last && task.status == TaskStatus::Working {
                                    "working"
                                } else {
                                    "done"
                                };
                                rows.push((clean, kind));
                            }
                        } else {
                            let k = match task.status {
                                TaskStatus::Working => "working",
                                TaskStatus::Done => "done",
                                TaskStatus::Failed => "error",
                                TaskStatus::Stopped => "pending",
                            };
                            rows.push((task.title.clone(), k));
                        }

                        // Mini orb anchored cleanly beside the vertical timeline.
                        let (tl_area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), rows.len() as f32 * 44.0 + 4.0), Sense::hover());
                        let orb_c = Pos2::new(tl_area.left() + 20.0, tl_area.top() + 20.0);
                        paint_orb_controlled(&p, orb_c, 34.0, &self.orb_ctrl, t);

                        let rail_x = tl_area.left() + 50.0;
                        if rows.len() > 1 {
                            p.line_segment(
                                [Pos2::new(rail_x, tl_area.top() + 20.0), Pos2::new(rail_x, tl_area.top() + (rows.len() - 1) as f32 * 44.0 + 20.0)],
                                Stroke::new(1.5_f32, rgba(0x3B, 0x98, 0xFF, 110)),
                            );
                        }
                        for (i, (label, kind)) in rows.iter().enumerate() {
                            let ry = tl_area.top() + i as f32 * 44.0;
                            let dot_c = Pos2::new(rail_x, ry + 19.0);
                            let dot_col = match *kind {
                                "done" => OK_GREEN,
                                "working" => ACCENT,
                                "error" => ERROR_RED,
                                _ => TEXT_TERTIARY,
                            };
                            p.circle_filled(dot_c, 3.8, dot_col);
                            let card = Rect::from_min_size(
                                Pos2::new(rail_x + 14.0, ry + 2.0),
                                Vec2::new((tl_area.right() - rail_x - 20.0).max(180.0), 34.0),
                            );
                            p.rect_filled(card.translate(Vec2::new(0.0, 1.5)), 9.0, shadow_a(12));
                            p.rect_filled(card, 9.0, card_bg);
                            p.rect_stroke(card, 9.0, Stroke::new(1.0_f32, border_col), StrokeKind::Inside);

                            let shown = truncate_to_width(&p, label, font_prop(12.2), card.width() - 56.0);
                            p.circle_filled(Pos2::new(card.left() + 14.0, card.center().y), 3.0, dot_col);
                            p.text(Pos2::new(card.left() + 25.0, card.center().y), Align2::LEFT_CENTER, shown, font_prop(12.2), ink);

                            let rc = Pos2::new(card.right() - 18.0, card.center().y);
                            match *kind {
                                "done" => paint_check(&p, rc, OK_GREEN, 11.0),
                                "working" => {
                                    if self.orb_ctrl.reduced_motion {
                                        p.circle_filled(rc, 4.0, ACCENT);
                                    } else {
                                        paint_step_ring(&p, rc, 6.2, t, ACCENT);
                                    }
                                }
                                "error" => {
                                    p.text(rc, Align2::CENTER_CENTER, "!", font_semibold(12.0), ERROR_RED);
                                }
                                _ => {
                                    p.circle_stroke(rc, 4.5, Stroke::new(1.2_f32, TEXT_TERTIARY));
                                }
                            }
                        }

                        // Subtle live activity status line beneath timeline.
                        if !self.activity.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.add_space(62.0);
                                let col = match self.activity_kind {
                                    ActivityKind::Error => ERROR_RED,
                                    ActivityKind::Warn => WARN_AMBER,
                                    ActivityKind::Success => OK_GREEN,
                                    ActivityKind::Info => ink_sec,
                                };
                                ui.label(RichText::new(&self.activity).font(font_prop(11.0)).color(col));
                            });
                        }
                    } else {
                        // Calm, minimal empty state featuring our static luminous orb.
                        ui.add_space(46.0);
                        let (e_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover());
                        let p = ui.painter().clone();
                        paint_orb_controlled(&p, Pos2::new(e_rect.center().x, e_rect.top() + 44.0), 66.0, &self.orb_ctrl, t);
                        p.text(Pos2::new(e_rect.center().x, e_rect.top() + 104.0), Align2::CENTER_CENTER, "Ready when you are", font_semibold(16.0), ink);
                        p.text(Pos2::new(e_rect.center().x, e_rect.top() + 128.0), Align2::CENTER_CENTER, "Try “Open OBS Studio”, “Snap Edge top-left”, or press the mic.", font_prop(12.0), ink_sec);
                    }
                });
        });
    }

    fn render_about_page(
        &mut self,
        ui: &mut Ui,
        _ctx: &Context,
        rect: Rect,
        t: f32,
        dark: bool,
        ink: Color32,
        ink_sec: Color32,
        border_col: Color32,
    ) {
        let inner = rect.shrink(28.0);
        let p = ui.painter().clone();
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)), |ui| {
            let (lock, _) = ui.allocate_exact_size(Vec2::new(inner.width(), 90.0), Sense::hover());
            paint_orb_controlled(&p, Pos2::new(lock.left() + 38.0, lock.center().y), 64.0, &self.orb_ctrl, t);
            p.text(Pos2::new(lock.left() + 86.0, lock.center().y - 10.0), Align2::LEFT_CENTER, "SkyDesk", font_semibold(22.0), ink);
            p.text(Pos2::new(lock.left() + 86.0, lock.center().y + 14.0), Align2::LEFT_CENTER, "Your local-first Windows desktop assistant · v0.1.0", font_prop(12.0), ink_sec);

            ui.add_space(12.0);
            let card = ui.allocate_exact_size(Vec2::new(inner.width(), 120.0), Sense::hover()).0;
            p.rect_filled(card, 12.0, if dark { DARK_CARD } else { CARD_BG });
            p.rect_stroke(card, 12.0, Stroke::new(1.0_f32, border_col), StrokeKind::Inside);
            p.text(Pos2::new(card.left() + 18.0, card.top() + 26.0), Align2::LEFT_CENTER, "Listen · Understand · Act · Verify", font_semibold(13.5), ink);
            p.text(
                Pos2::new(card.left() + 18.0, card.top() + 54.0),
                Align2::LEFT_CENTER,
                "Built natively in Rust with Windows UI Automation, CDP browser control, DWM window snapping,",
                font_prop(11.8),
                ink_sec,
            );
            p.text(
                Pos2::new(card.left() + 18.0, card.top() + 74.0),
                Align2::LEFT_CENTER,
                "DPAPI-encrypted credentials, and strict zero-out-of-pocket-cost operation.",
                font_prop(11.8),
                ink_sec,
            );
            p.text(
                Pos2::new(card.left() + 18.0, card.top() + 98.0),
                Align2::LEFT_CENTER,
                format!("Reduced motion: {} · WinEvent sync: {}", if self.orb_ctrl.reduced_motion { "On" } else { "Off" }, if crate::desktop_state::hook_active() { "Active" } else { "Idle" }),
                font_mono(10.5),
                TEXT_TERTIARY,
            );
        });
    }

    fn top_bar(&mut self, ui: &mut Ui, ctx: &Context, _t: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
        let p = ui.painter().clone();
        let dark = self.settings.dark_mode;
        let ink = if dark { DARK_TEXT } else { TEXT };

        // Mini orb + SkyDesk wordmark on top-left.
        paint_orb_controlled(&p, Pos2::new(rect.left() + 24.0, rect.center().y), 22.0, &self.orb_ctrl, 0.0);
        p.text(Pos2::new(rect.left() + 42.0, rect.center().y), Align2::LEFT_CENTER, "SkyDesk", font_semibold(13.5), ink);

        // Clean Windows-style caption controls on top-right: minimize (—), float widget (□), close (×).
        let btn = 28.0;
        let gap_c = 4.0;
        let close_rect = Rect::from_center_size(Pos2::new(rect.right() - 20.0, rect.center().y), Vec2::splat(btn));
        let float_rect = close_rect.translate(Vec2::new(-(btn + gap_c), 0.0));
        let min_rect = float_rect.translate(Vec2::new(-(btn + gap_c), 0.0));

        let close_resp = ui.interact(close_rect, Id::new("win_close"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Collapse to floating assistant");
        let float_resp = ui.interact(float_rect, Id::new("win_float"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Floating compact mode");
        let min_resp = ui.interact(min_rect, Id::new("win_min"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Minimize");

        if close_resp.hovered() { p.rect_filled(close_rect, 6.0, ERROR_RED); }
        if float_resp.hovered() { p.rect_filled(float_rect, 6.0, if dark { white_a(18) } else { ink_a(14) }); }
        if min_resp.hovered() { p.rect_filled(min_rect, 6.0, if dark { white_a(18) } else { ink_a(14) }); }

        paint_close_x(&p, close_rect.center(), if close_resp.hovered() { WHITE } else { ink });
        p.rect_stroke(Rect::from_center_size(float_rect.center(), Vec2::splat(9.0)), 1.5, Stroke::new(1.3_f32, ink), StrokeKind::Middle);
        paint_minus(&p, min_rect.center(), ink);

        // Drag titlebar to move window.
        let drag_rect = Rect::from_min_max(Pos2::new(rect.left() + 110.0, rect.top()), Pos2::new(min_rect.left() - 8.0, rect.bottom()));
        let drag_resp = ui.interact(drag_rect, Id::new("title_drag"), Sense::click_and_drag());
        if drag_resp.drag_started() && !self.is_screenshot_mode() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        if close_resp.clicked() || float_resp.clicked() {
            self.set_compact_hud(ctx, true);
        }
        if min_resp.clicked() {
            self.stop_and_minimize(ctx);
        }
    }

    fn pill_row(&mut self, ui: &mut Ui, ctx: &Context, t: f32) {
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 86.0), Sense::hover());
        let p = ui.painter().clone();

        let st = self.orb_ctrl.state;
        let active = st.is_active();
        let label = st.label();
        let sub_text = if st == OrbState::Working && self.hud_msg.get(Instant::now()).is_none() {
            self.active_task_index()
                .and_then(|i| self.tasks.get(i))
                .map(|tk| tk.title.clone())
        } else {
            None
        };

        // Refined orb tightly paired with the unified status pill directly beneath it.
        let orb_center = Pos2::new(row.center().x, row.top() + 24.0);
        paint_orb_controlled(&p, orb_center, hud::OrbMetrics::COMPACT.base_diameter, &self.orb_ctrl, t);

        let orb_resp = ui
            .interact(Rect::from_center_size(orb_center, Vec2::splat(48.0)), Id::new("hero_orb"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if active { "Stop" } else { "Speak to SkyDesk" });
        let orb_clicked = orb_resp.clicked();

        // Compact, unified translucent status capsule directly anchored under the orb.
        let lbl_font = font_semibold(11.8);
        let sub_font = font_prop(9.8);
        let lw = text_width(&p, label, lbl_font.clone());
        let sw = sub_text
            .as_ref()
            .map(|s| text_width(&p, &smart_shorten_words(s, 36), sub_font.clone()))
            .unwrap_or(0.0);
        let has_stop = matches!(st, OrbState::Listening | OrbState::Understanding | OrbState::Speaking);
        let has_ring = st == OrbState::Working;
        let right_slot = if has_stop || has_ring { 24.0 } else { 0.0 };
        let pad_x = 14.0;
        let pill_w = (pad_x + lw.max(sw) + right_slot + pad_x - if has_stop || has_ring { 5.0 } else { 0.0 })
            .clamp(78.0, row.width() - 24.0);
        let pill_h = if sub_text.is_some() { 34.0 } else { 26.0 };
        let pill_rect = Rect::from_min_size(
            Pos2::new(row.center().x - pill_w * 0.5, orb_center.y + 22.0),
            Vec2::new(pill_w, pill_h),
        );

        let pill_resp = ui.interact(pill_rect, Id::new("task_pill"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let stop_center = Pos2::new(pill_rect.right() - 14.0, pill_rect.center().y);
        let stop_rect = Rect::from_center_size(stop_center, Vec2::splat(20.0));
        let stop_resp = if has_stop || has_ring {
            Some(ui.interact(stop_rect, Id::new("pill_stop"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Stop SkyDesk"))
        } else {
            None
        };
        let stop_clicked = stop_resp.as_ref().map(|r| r.clicked()).unwrap_or(false);
        let pill_clicked = pill_resp.clicked() && !stop_clicked;

        // Restrained, ultra-soft translucent shadow + crisp subtle rim (no heavy dark block).
        p.rect_filled(pill_rect.translate(Vec2::new(0.0, 2.5)).expand(1.5), pill_h * 0.5 + 1.5, shadow_a(9));
        p.rect_filled(pill_rect.translate(Vec2::new(0.0, 1.0)), pill_h * 0.5, shadow_a(14));
        p.rect_filled(
            pill_rect,
            pill_h * 0.5,
            if pill_resp.hovered() { rgba(255, 255, 255, 248) } else { rgba(249, 252, 255, 234) },
        );
        p.rect_stroke(pill_rect, pill_h * 0.5, Stroke::new(1.0_f32, white_a(230)), StrokeKind::Inside);

        let text_col = if st == OrbState::Error { ERROR_RED } else if st == OrbState::Success { OK_GREEN } else { TEXT };
        let text_x = if has_stop || has_ring { pill_rect.left() + 13.0 } else { pill_rect.center().x };
        let align = if has_stop || has_ring { Align2::LEFT_CENTER } else { Align2::CENTER_CENTER };
        if let Some(sub) = &sub_text {
            let shown_sub = smart_shorten_words(sub, 36);
            p.text(Pos2::new(text_x, pill_rect.top() + 10.5), align, label, lbl_font, text_col);
            p.text(Pos2::new(text_x, pill_rect.bottom() - 9.5), align, shown_sub, sub_font, TEXT_SECONDARY);
        } else {
            p.text(Pos2::new(text_x, pill_rect.center().y), align, label, lbl_font, text_col);
        }

        if has_stop {
            if let Some(resp) = stop_resp.as_ref() {
                paint_stop_button(&p, stop_center, 17.0, resp.hovered(), resp.is_pointer_button_down_on());
            }
        } else if has_ring {
            if self.orb_ctrl.reduced_motion {
                p.circle_filled(stop_center, 3.8, ACCENT);
            } else {
                paint_step_ring(&p, stop_center, 5.8, t, ACCENT);
            }
        }

        if stop_clicked {
            self.stop_all(ctx, "Stopped. Voice and desktop actions are off.");
        } else if orb_clicked {
            if matches!(self.voice_state, VoiceState::Listening | VoiceState::Starting) {
                self.stop_voice_internal();
                self.set_activity(ActivityKind::Info, "Voice stopped.");
            } else {
                self.start_voice(ctx);
            }
        } else if pill_clicked && self.compact_hud {
            self.set_compact_hud(ctx, false);
            self.nav_page = NavPage::Home;
            self.show_settings = false;
            self.menu = None;
            self.focus_requested = true;
        }
    }

    fn composer_card(&mut self, ui: &mut Ui, ctx: &Context, t: f32) {
        let width = ui.available_width();
        let dark = self.settings.dark_mode;
        let working = self.working.is_some();
        let voice_active = matches!(self.voice_state, VoiceState::Listening | VoiceState::Starting);
        let card_h = 56.0;
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(width, 80.0), Sense::hover());
        let p = ui.painter().clone();

        // Outer subtle hint below composer (matches concept board: "Ctrl + Enter to send").
        p.text(
            Pos2::new(row_rect.left() + 56.0, row_rect.bottom() - 8.0),
            Align2::LEFT_CENTER,
            if working { "Working · Esc Esc to stop" } else { "Ctrl + Enter to send" },
            font_prop(10.5),
            TEXT_TERTIARY,
        );

        // Left circular microphone button outside pill (exact concept board layout).
        let mic_c = Pos2::new(row_rect.left() + 21.0, row_rect.top() + card_h * 0.5);
        let mic_rect = Rect::from_center_size(mic_c, Vec2::splat(38.0));
        let mic_resp = ui
            .interact(mic_rect, Id::new("composer_mic"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if voice_active { "Stop voice" } else { "Speak to SkyDesk" });
        let mic_bg = if voice_active {
            ACCENT
        } else if mic_resp.hovered() {
            ACCENT_SOFT
        } else if dark {
            DARK_CARD
        } else {
            rgba(0xEA, 0xF2, 0xFC, 255)
        };
        p.circle_filled(mic_c, 19.0, mic_bg);
        p.circle_stroke(mic_c, 19.0, Stroke::new(1.0_f32, if voice_active { ACCENT } else { if dark { DARK_HAIRLINE } else { HAIRLINE } }));
        match self.voice_state {
            VoiceState::Listening => paint_waveform(&p, mic_c, t, WHITE, 0.72),
            VoiceState::Starting => paint_step_ring(&p, mic_c, 7.0, t, WHITE),
            VoiceState::Unavailable => paint_mic_glyph(&p, mic_c, ERROR_RED, true),
            VoiceState::Off => paint_mic_glyph(&p, mic_c, if mic_resp.hovered() { ACCENT } else { if dark { DARK_TEXT } else { TEXT } }, false),
        }

        // Main rounded command pill.
        let card_rect = Rect::from_min_size(
            Pos2::new(row_rect.left() + 48.0, row_rect.top()),
            Vec2::new((row_rect.width() - 48.0).max(200.0), card_h),
        );
        let focused_now = ctx.memory(|m| m.has_focus(self.composer_id));
        p.rect_filled(card_rect.translate(Vec2::new(0.0, 2.5)).expand(1.5), 28.0, shadow_a(18));
        p.rect_filled(card_rect, 28.0, if dark { DARK_CARD } else { CARD_BG });
        p.rect_stroke(
            card_rect,
            28.0,
            Stroke::new(if focused_now { 1.6_f32 } else { 1.0_f32 }, if focused_now { ACCENT } else { if dark { DARK_HAIRLINE } else { HAIRLINE } }),
            StrokeKind::Inside,
        );

        // Right toolbar inside pill: paperclip (attach), monitor (screen awareness), solid blue Send (>).
        let send_c = Pos2::new(card_rect.right() - 28.0, card_rect.center().y);
        let send_rect = Rect::from_center_size(send_c, Vec2::splat(38.0));
        let scr_c = Pos2::new(send_c.x - 42.0, card_rect.center().y);
        let scr_rect = Rect::from_center_size(scr_c, Vec2::splat(28.0));
        let clip_c = Pos2::new(scr_c.x - 32.0, card_rect.center().y);
        let clip_rect = Rect::from_center_size(clip_c, Vec2::splat(28.0));

        let edit_rect = Rect::from_min_max(
            Pos2::new(card_rect.left() + 20.0, card_rect.top() + 14.0),
            Pos2::new(clip_rect.left() - 8.0, card_rect.bottom() - 10.0),
        );
        let edit = TextEdit::multiline(&mut self.draft)
            .id(self.composer_id)
            .frame(false)
            .desired_width(f32::INFINITY)
            .desired_rows(1)
            .hint_text(RichText::new("Tell SkyDesk what you want done...").size(13.0).color(TEXT_TERTIARY))
            .font(font_prop(13.0))
            .text_color(if dark { DARK_TEXT } else { TEXT })
            .margin(Margin::same(0))
            .lock_focus(true);
        let edit_resp = ui
            .new_child(UiBuilder::new().max_rect(edit_rect).layout(Layout::top_down(Align::Min)))
            .add(edit);
        if self.focus_requested {
            edit_resp.request_focus();
            self.focus_requested = false;
        }
        if self.request_submit {
            self.request_submit = false;
            self.submit_draft(ctx);
        }

        let clip_resp = ui.interact(clip_rect, Id::new("composer_clip"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Attach file path (paste or type path)");
        if clip_resp.hovered() { p.circle_filled(clip_c, 13.0, if dark { white_a(16) } else { ink_a(10) }); }
        paint_paperclip_icon(&p, clip_c, if clip_resp.hovered() { ACCENT } else { TEXT_SECONDARY });

        let scr_on = self.settings.screen_share_enabled;
        let scr_resp = ui.interact(scr_rect, Id::new("composer_screen"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text(if scr_on { "Screen awareness: ON (click to disable)" } else { "Screen awareness: OFF (click to enable)" });
        if scr_resp.hovered() || scr_on { p.circle_filled(scr_c, 13.0, if scr_on { ACCENT_SOFT } else if dark { white_a(16) } else { ink_a(10) }); }
        paint_monitor_icon(&p, scr_c, if scr_on { ACCENT } else { TEXT_SECONDARY });

        let send_resp = ui.interact(send_rect, Id::new("composer_send"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).on_hover_text(if working { "Stop" } else { "Send (Ctrl+Enter)" });
        if working {
            paint_stop_button(&p, send_c, 36.0, send_resp.hovered(), send_resp.is_pointer_button_down_on());
        } else {
            let can_send = !self.draft.trim().is_empty();
            let bg_s = if !can_send { fade(ACCENT, 0.45) } else if send_resp.is_pointer_button_down_on() { ACCENT_PRESSED } else if send_resp.hovered() { ACCENT_HOVER } else { ACCENT };
            p.circle_filled(send_c, 18.0, bg_s);
            paint_send_icon(&p, send_c, WHITE);
        }

        if mic_resp.clicked() {
            if voice_active {
                self.stop_voice_internal();
                self.set_activity(ActivityKind::Info, "Voice stopped.");
            } else {
                self.start_voice(ctx);
            }
        }
        if clip_resp.clicked() {
            // Insert clipboard text path if available, otherwise prompt user cleanly.
            #[cfg(windows)]
            if let Some(txt) = win::clipboard_get_text().filter(|s| !s.trim().is_empty()) {
                let ptxt = txt.trim();
                if !self.draft.is_empty() && !self.draft.ends_with(' ') { self.draft.push(' '); }
                self.draft.push_str(ptxt);
                self.focus_requested = true;
            } else {
                self.set_activity(ActivityKind::Info, "Copy a file path to clipboard, then click Attach.");
            }
        }
        if scr_resp.clicked() {
            self.settings.screen_share_enabled = !self.settings.screen_share_enabled;
            self.settings.save();
            self.set_activity(
                ActivityKind::Info,
                if self.settings.screen_share_enabled { "Screen awareness enabled." } else { "Screen awareness disabled." },
            );
        }
        if send_resp.clicked() {
            if working {
                self.stop_all(ctx, "Stopped. Voice and desktop actions are off.");
            } else if !self.draft.trim().is_empty() {
                self.submit_draft(ctx);
            }
        }
    }

    fn status_line(&mut self, ui: &mut Ui, _ctx: &Context, t: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
        let p = ui.painter().clone();
        let x_left = rect.left() + 4.0;
        let active = self.working.is_some() || matches!(self.voice_state, VoiceState::Listening | VoiceState::Starting);

        // Right-hand hint: key cap + caption.
        let hint = if active {
            if self.working.is_some() {
                let hint_txt = "Esc Esc to stop";
                let tw = text_width(&p, hint_txt, font_prop(11.0));
                let x = rect.right() - 4.0 - tw;
                p.text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, hint_txt, font_prop(11.0), TEXT_TERTIARY);
                x - 10.0
            } else {
                let cap_text = "Esc";
                let cap_font = font_semibold(9.5);
                let stop_font = font_semibold(11.0);
                let stop_w = text_width(&p, "to stop", stop_font.clone());
                let cap_w = text_width(&p, cap_text, cap_font.clone()) + 10.0;
                let cap_rect = Rect::from_center_size(
                    Pos2::new(rect.right() - 10.0 - stop_w - 5.0 - cap_w * 0.5, rect.center().y),
                    Vec2::new(cap_w, 17.0),
                );
                p.rect_filled(cap_rect, 4.0, Color32::from_rgb(0x10, 0x23, 0x48));
                p.text(cap_rect.center(), Align2::CENTER_CENTER, cap_text, cap_font, WHITE);
                p.text(Pos2::new(cap_rect.right() + 5.0, rect.center().y), Align2::LEFT_CENTER, "to stop", stop_font, TEXT_SECONDARY);
                cap_rect.left() - 10.0
            }
        } else {
            let cap_text = self.settings.shortcut_label();
            let cap_font = font_semibold(9.5);
            let cap_w = text_width(&p, &cap_text, cap_font.clone()) + 14.0;
            let cap_rect = Rect::from_center_size(
                Pos2::new(rect.right() - 4.0 - cap_w * 0.5, rect.center().y),
                Vec2::new(cap_w, 18.0),
            );
            p.rect_filled(cap_rect, 5.0, rgba(45, 134, 247, 24));
            p.rect_stroke(cap_rect, 5.0, Stroke::new(1.0_f32, rgba(45, 134, 247, 70)), StrokeKind::Inside);
            p.text(cap_rect.center(), Align2::CENTER_CENTER, &cap_text, cap_font, Color32::from_rgb(0x1B, 0x5E, 0xBF));
            cap_rect.left() - 10.0
        };

        // Activity text.
        let dot_color = match self.activity_kind {
            ActivityKind::Info => ACCENT,
            ActivityKind::Success => OK_GREEN,
            ActivityKind::Error => ERROR_RED,
            ActivityKind::Warn => WARN_AMBER,
        };
        let pulse = if self.working.is_some() { 0.55 + 0.45 * (t * 4.0).sin().abs() } else { 1.0 };
        p.circle_filled(Pos2::new(x_left + 4.0, rect.center().y), 3.0, fade(dot_color, pulse));
        let max_text_w = (hint - x_left - 18.0).max(60.0);
        let shown = truncate_to_width(&p, &self.activity, font_prop(11.5), max_text_w);
        let text_color = match self.activity_kind {
            ActivityKind::Error => ERROR_RED,
            ActivityKind::Warn => WARN_AMBER,
            ActivityKind::Success => Color32::from_rgb(0x0F, 0x6E, 0x48),
            _ => TEXT_SECONDARY,
        };
        p.text(Pos2::new(x_left + 14.0, rect.center().y), Align2::LEFT_CENTER, shown, font_prop(11.5), text_color);
    }

    fn notes_panel(&mut self, ui: &mut Ui, ctx: &Context, t: f32) {
        let avail = ui.available_size();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(avail.x, avail.y.max(140.0)), Sense::hover());
        let p = ui.painter().clone();
        p.rect_filled(rect.translate(Vec2::new(0.0, 2.0)), 18.0, shadow_a(14));
        p.rect_filled(rect, 17.0, rgba(0xEA, 0xF4, 0xFF, 190));
        p.rect_stroke(rect, 17.0, Stroke::new(1.0_f32, rgba(118, 165, 236, 70)), StrokeKind::Inside);
        p.line_segment(
            [Pos2::new(rect.left() + 14.0, rect.top() + 1.0), Pos2::new(rect.right() - 14.0, rect.top() + 1.0)],
            Stroke::new(1.0_f32, white_a(190)),
        );

        if self.show_settings {
            self.render_settings(ui, ctx, rect);
        } else {
            self.render_notes(ui, ctx, rect, t);
        }
    }

    fn render_notes(&mut self, ui: &mut Ui, ctx: &Context, rect: Rect, _t: f32) {
        let p = ui.painter().clone();
        // Header: padding 16,6,16,16; row spacing 6.
        let header_y = rect.top() + 22.0;
        p.text(Pos2::new(rect.left() + 16.0, header_y), Align2::LEFT_CENTER, "Task notes", font_semibold(13.0), TEXT);
        let count_txt = format!("{} task{}", self.tasks.len(), if self.tasks.len() == 1 { "" } else { "s" });
        let title_w = text_width(&p, "Task notes", font_semibold(13.0));
        p.text(
            Pos2::new(rect.left() + 16.0 + title_w + 10.0, header_y + 0.5),
            Align2::LEFT_CENTER,
            count_txt,
            font_prop(11.0),
            TEXT_TERTIARY,
        );
        if let Some(task) = self.tasks.get(self.selected_task) {
            if task.status == TaskStatus::Working {
                let badge = Rect::from_min_size(Pos2::new(rect.left() + 16.0 + title_w + 70.0, header_y - 9.0), Vec2::new(64.0, 18.0));
                p.rect_filled(badge, 9.0, rgba(45, 134, 247, 34));
                p.text(badge.center(), Align2::CENTER_CENTER, "IN PROGRESS", font_semibold(8.0), Color32::from_rgb(0x1B, 0x5E, 0xBF));
            }
        }

        // Pin toggle: 32x30 at top-right, "Keep on top".
        let pin_rect = Rect::from_min_size(Pos2::new(rect.right() - 10.0 - 32.0, rect.top() + 6.0), Vec2::new(32.0, 30.0));
        let pin_resp = ui
            .interact(pin_rect, Id::new("notes_pin"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if self.pinned { "Stop keeping on top" } else { "Keep on top" });
        if pin_resp.hovered() || pin_resp.is_pointer_button_down_on() {
            p.rect_filled(pin_rect, 8.0, ink_a(16));
        }
        paint_pin(&p, pin_rect.center(), if self.pinned { ACCENT } else { TEXT_SECONDARY }, self.pinned);

        // Directory + File comboboxes.
        let combos_top = rect.top() + 40.0;
        let combos_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 16.0, combos_top),
            Pos2::new(rect.right() - 16.0, combos_top + 28.0),
        );

        let file_labels: Vec<String> = self
            .tasks
            .iter()
            .enumerate()
            .map(|(i, task)| format!("{:03} · {}", i + 1, truncate_chars(&task.title, 30)))
            .collect();
        let selected_file_label = if self.notes_dir == "Tasks" {
            self.tasks
                .get(self.selected_task)
                .map(|t| format!("{:03} · {}", self.selected_task + 1, truncate_chars(&t.title, 30)))
                .unwrap_or_else(|| "No files".to_string())
        } else {
            "All notes".to_string()
        };
        let notes_dir = self.notes_dir.clone();

        ui.scope_builder(UiBuilder::new().max_rect(combos_rect), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                ui.style_mut().spacing.button_padding = Vec2::new(9.0, 3.0);
                egui::ComboBox::from_id_salt("notes_dir_combo")
                    .width(104.0)
                    .selected_text(RichText::new(&notes_dir).size(11.5).color(TEXT))
                    .show_ui(ui, |ui| {
                        if ui.selectable_value(&mut self.notes_dir, "Tasks".to_string(), "Tasks").clicked() {
                            ui.close_menu();
                        }
                        if ui.selectable_value(&mut self.notes_dir, "Notes".to_string(), "Notes").clicked() {
                            ui.close_menu();
                        }
                        if ui.selectable_value(&mut self.notes_dir, "Plan".to_string(), "Plan").clicked() {
                            ui.close_menu();
                        }
                        if ui.selectable_value(&mut self.notes_dir, "Chat".to_string(), "Chat").clicked() {
                            ui.close_menu();
                        }
                        if ui.selectable_value(&mut self.notes_dir, "Diagnostics".to_string(), "Diagnostics").clicked() {
                            ui.close_menu();
                        }
                    });
                let remaining = (combos_rect.width() - 116.0).max(160.0);
                if self.notes_dir == "Tasks" {
                    egui::ComboBox::from_id_salt("notes_file_combo")
                        .width(remaining)
                        .selected_text(RichText::new(&selected_file_label).size(11.5).color(if self.tasks.is_empty() { TEXT_TERTIARY } else { TEXT }))
                        .show_ui(ui, |ui| {
                            ui.set_min_width(remaining);
                            if self.tasks.is_empty() {
                                ui.label(RichText::new("No files").size(11.5).color(TEXT_TERTIARY));
                            }
                            for (i, label) in file_labels.iter().enumerate() {
                                if ui.selectable_value(&mut self.selected_task, i, label).clicked() {
                                    ui.close_menu();
                                }
                            }
                        });
                } else if self.notes_dir == "Plan" {
                    let status_txt = format!(
                        "{}/{} verified",
                        self.task_ledger.completed_count(),
                        self.task_ledger.steps.len()
                    );
                    ui.label(RichText::new(status_txt).size(11.0).color(TEXT_SECONDARY));
                    if let Some(pause) = self.active_pause.clone() {
                        let is_paused = pause.load(Ordering::Relaxed);
                        if soft_button(ui, "plan_pause_btn", if is_paused { "Resume" } else { "Pause" }, false, 68.0) {
                            pause.store(!is_paused, Ordering::Relaxed);
                        }
                    }
                    if self.working.is_some() && soft_button(ui, "plan_stop_btn", "Stop", false, 54.0) {
                        self.stop_all(ctx, "Stopped by user.");
                    }
                } else if self.notes_dir == "Chat" {
                    let conv_title = truncate_chars(&self.conversations.active().title, 26);
                    ui.label(RichText::new(conv_title).size(11.5).color(TEXT_SECONDARY));
                    if soft_button(ui, "new_chat_btn", "New chat", false, 78.0) {
                        self.conversations.new_conversation();
                        self.set_activity(ActivityKind::Info, "Started a new conversation.");
                    }
                } else if self.notes_dir == "Diagnostics" {
                    ui.label(RichText::new("Turn timeline (redacted)").size(11.0).color(TEXT_TERTIARY));
                    if soft_button(ui, "export_diag_btn", "Export log", false, 84.0) {
                        let out_path = settings::data_dir().join("diagnostics-export.txt");
                        let body = format!(
                            "SkyDesk Diagnostics Export\n{}\n\n{}\n",
                            now_label(),
                            diagnostics::format_recent(200)
                        );
                        match fs::write(&out_path, body) {
                            Ok(()) => self.set_activity(ActivityKind::Success, format!("Exported diagnostics to {}", out_path.display())),
                            Err(e) => self.set_activity(ActivityKind::Error, format!("Could not export diagnostics: {e}")),
                        }
                    }
                } else {
                    egui::ComboBox::from_id_salt("notes_file_combo_notes")
                        .width(remaining)
                        .selected_text(RichText::new("All notes").size(11.5).color(TEXT))
                        .show_ui(ui, |ui| {
                            let mut dummy = 0usize;
                            let _ = ui.selectable_value(&mut dummy, 0, "All notes");
                        });
                }
            });
        });

        // Separator line.
        p.line_segment(
            [Pos2::new(rect.left() + 16.0, combos_top + 33.0), Pos2::new(rect.right() - 16.0, combos_top + 33.0)],
            Stroke::new(1.0_f32, ink_a(22)),
        );

        // File contents in Consolas, selectable, scrollable.
        let content = self.notes_content();
        let content_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 16.0, combos_top + 38.0),
            Pos2::new(rect.right() - 8.0, rect.bottom() - 8.0),
        );
        ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| {
            ScrollArea::vertical()
                .id_salt("notes_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(content_rect.width() - 10.0);
                    ui.add(
                        egui::Label::new(RichText::new(content).font(font_mono(11.3)).color(Color32::from_rgb(0x1E, 0x33, 0x58)))
                            .selectable(true)
                            .wrap(),
                    );
                });
        });

        if pin_resp.clicked() && !self.is_screenshot_mode() {
            self.pinned = !self.pinned;
            self.settings.keep_on_top = self.pinned;
            self.settings.save();
            let level = if self.pinned { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
            if self.pinned {
                self.set_activity(ActivityKind::Info, "Task notes will stay on top of other windows.");
            } else {
                self.set_activity(ActivityKind::Info, "Task notes are no longer pinned.");
            }
        }
    }

    fn notes_content(&self) -> String {
        if self.notes_dir == "Plan" {
            return self.task_ledger.format_for_ui();
        }
        if self.notes_dir == "Diagnostics" {
            return format!(
                "DIAGNOSTICS (last 40 events, secrets redacted)\n────────────────────────────────────────────\n{}",
                diagnostics::format_recent(40)
            );
        }
        if self.notes_dir == "Chat" {
            let conv = self.conversations.active();
            let mut out = format!("CONVERSATION: {}\n", conv.title);
            out.push_str(&format!(
                "({} saved conversation{} · {} message{} in active thread)\n",
                self.conversations.conversations.len(),
                if self.conversations.conversations.len() == 1 { "" } else { "s" },
                conv.messages.len(),
                if conv.messages.len() == 1 { "" } else { "s" },
            ));
            out.push_str("────────────────────────────────────────────\n");
            if !conv.summary.is_empty() {
                out.push_str(&format!("[Summary] {}\n\n", conv.summary));
            }
            if conv.messages.is_empty() {
                out.push_str("No messages yet.\n\nAsk a question or give a multi-step command — follow-ups\nlike \"What about tomorrow?\" or \"Open the second one\" will\nuse this thread's context automatically.\n");
            } else {
                for m in &conv.messages {
                    let who = match m.role {
                        conversation::Role::User => "YOU",
                        conversation::Role::Assistant => "SKYDESK",
                        conversation::Role::Tool => "TOOL",
                        conversation::Role::Observation => "OBS",
                        conversation::Role::Error => "ERR",
                        conversation::Role::System => "SYS",
                    };
                    out.push_str(&format!("{who}: {}\n\n", m.content));
                }
            }
            return out;
        }
        if self.notes_dir == "Notes" {
            let mut out = String::from("ALL NOTES\n\n");
            let mut any = false;
            for (i, task) in self.tasks.iter().enumerate() {
                for note in &task.notes {
                    any = true;
                    out.push_str(&format!("• [{:03} {}] {}\n", i + 1, task.title, note));
                }
            }
            if !any {
                out.push_str("No notes yet.\n\nSay or type “note buy milk” and it will be kept here,\nattached to the current task.\n");
            }
            return out;
        }
        let Some(task) = self.tasks.get(self.selected_task) else {
            return "No files\n\nRun a command and its activity and notes will appear here.".to_string();
        };
        let mut out = String::new();
        out.push_str(&format!("{:03} · {}\n", self.selected_task + 1, task.title));
        out.push_str(&format!("{}  ·  {}  ·  {}\n", task.status.label(), task.time, task.id_label()));
        out.push_str("────────────────────────────────────────────\n");
        out.push_str(&format!("PROMPT  {}\n", task.prompt));
        out.push_str("ACTIVITY\n");
        if task.log.is_empty() {
            out.push_str("(nothing logged yet)\n");
        } else {
            for line in &task.log {
                out.push_str(line);
                out.push('\n');
            }
        }
        out.push_str("\nNOTES\n");
        if task.notes.is_empty() {
            out.push_str("(none yet — say “note …” to add one)\n");
        } else {
            for note in &task.notes {
                out.push_str(&format!("• {note}\n"));
            }
        }
        out
    }

    fn render_settings(&mut self, ui: &mut Ui, ctx: &Context, rect: Rect) {
        let mut s = self.settings.clone();
        let mut done_clicked = false;
        let mut open_folder = false;
        let dark = s.dark_mode;
        let border_col = if dark { DARK_HAIRLINE } else { HAIRLINE };
        let ink = if dark { DARK_TEXT } else { TEXT };
        let ink_sec = if dark { DARK_TEXT_SEC } else { TEXT_SECONDARY };
        let sub_nav_bg = if dark { rgba(20, 29, 46, 200) } else { rgba(242, 247, 253, 255) };
        let p = ui.painter().clone();

        // Compact 7-section left Settings sidebar (matching concept board).
        let sub_w = 148.0;
        let sub_rect = Rect::from_min_max(rect.left_top(), Pos2::new(rect.left() + sub_w, rect.bottom()));
        p.rect_filled(sub_rect, 0.0, sub_nav_bg);
        p.line_segment([Pos2::new(sub_rect.right(), sub_rect.top()), Pos2::new(sub_rect.right(), sub_rect.bottom())], Stroke::new(1.0_f32, border_col));

        let sub_in = sub_rect.shrink2(Vec2::new(10.0, 14.0));
        p.text(Pos2::new(sub_in.left() + 8.0, sub_in.top() + 8.0), Align2::LEFT_CENTER, "Settings", font_semibold(13.0), ink);
        for (i, sec) in SettingsSection::ALL.iter().enumerate() {
            let active = self.settings_section == *sec;
            let row = Rect::from_min_size(Pos2::new(sub_in.left(), sub_in.top() + 28.0 + i as f32 * 32.0), Vec2::new(sub_in.width(), 28.0));
            let resp = ui.interact(row, Id::new(("set_sec", i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if active {
                p.rect_filled(row, 8.0, if dark { rgba(29, 132, 245, 58) } else { ACCENT_SOFT });
            } else if resp.hovered() {
                p.rect_filled(row, 8.0, if dark { white_a(12) } else { ink_a(10) });
            }
            p.text(
                Pos2::new(row.left() + 12.0, row.center().y),
                Align2::LEFT_CENTER,
                sec.label(),
                if active { font_semibold(12.2) } else { font_prop(12.2) },
                if active { ACCENT } else { ink_sec },
            );
            if resp.clicked() {
                self.settings_section = *sec;
            }
        }

        let inner = Rect::from_min_max(
            Pos2::new(sub_rect.right() + 20.0, rect.top() + 16.0),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 16.0),
        );
        ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
            // Ensure TextEdit & ComboBox inputs always match the active light/dark theme cleanly!
            let input_bg = if dark { DARK_CARD } else { CARD_BG };
            let v = ui.visuals_mut();
            v.extreme_bg_color = input_bg;
            v.widgets.inactive.bg_fill = input_bg;
            v.widgets.inactive.weak_bg_fill = input_bg;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border_col);
            v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, ink);
            v.widgets.hovered.bg_fill = input_bg;
            v.widgets.hovered.bg_stroke = Stroke::new(1.2_f32, ACCENT);
            v.widgets.active.bg_fill = input_bg;
            v.widgets.active.bg_stroke = Stroke::new(1.4_f32, ACCENT);
            ui.set_width(inner.width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            ScrollArea::vertical()
                .id_salt("settings_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(self.settings_section.label()).font(font_semibold(15.5)).color(ink));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if soft_button(ui, "settings_done", "Back", false, 58.0) {
                                done_clicked = true;
                            }
                        });
                    });
                    ui.add_space(4.0);

                    match self.settings_section {
                        SettingsSection::General => {
                            switch_row(ui, "set_keep_focus", "Keep focus in SkyDesk", "Stay focused in the command composer after tasks finish.", &mut s.keep_focus);
                            switch_row(ui, "set_type_while", "Type while controlling apps", "Allow summoning the composer during active tasks.", &mut s.type_while_controlling);
                            switch_row(ui, "set_confirm_risk", "Confirm consequential actions", "Prompt before delete, overwrite, shutdown, or submit.", &mut s.confirm_risky_actions);
                            combo_row(ui, "Launcher shortcut", "set_shortcut", &mut s.launcher_shortcut, &[
                                ("ControlSpace", "Ctrl + Space"),
                                ("ControlShiftSpace", "Ctrl + Shift + Space"),
                                ("ControlAltSpace", "Ctrl + Alt + Space"),
                            ]);
                            ui.label(RichText::new("Ctrl + Space opens composer · Ctrl + Shift + Space starts listening.").font(font_prop(10.5)).color(TEXT_TERTIARY));
                        }
                        SettingsSection::VoiceAudio => {
                            combo_row(ui, "Speech engine", "set_voice_engine", &mut s.voice_engine, &[
                                ("parakeet", "Parakeet TDT 0.6B v2 (local CPU)"),
                                ("sapi", "Windows Speech (built-in)"),
                                ("gemini_live", "Gemini Live (free tier)"),
                            ]);
                            combo_row(ui, "Gemini Live model", "set_live_model", &mut s.live_model, &[
                                ("models/gemini-3.8-live", "Gemini 3.8 Live (Primary Default)"),
                                ("models/gemini-live-1", "Gemini Live 1 (GA Production)"),
                                ("models/gemini-4-live", "Gemini 4 Live (Legacy Compatible)"),
                            ]);
                            if let Some(prof) = crate::live_models::lookup(&s.live_model) {
                                ui.label(RichText::new(format!("Transport: {} · {}", prof.transport, prof.notes)).font(font_prop(10.0)).color(ink_sec));
                            }
                            ui.label(RichText::new("gemini-live-duplex-1 uses Live Interactions API (billed/min) and is disabled under zero-cost policy.").font(font_prop(9.6)).color(TEXT_TERTIARY));
                            switch_row(ui, "set_tts", "Spoken replies (TTS)", "Uses local Piper voice with Windows SAPI fallback.", &mut s.tts_enabled);
                            switch_row(ui, "set_save_rec", "Save task recordings", "Stores local desktop-control recordings on this PC.", &mut s.save_recordings);
                            switch_row(ui, "set_rec_mic", "Include microphone", "Applies when task recordings are enabled.", &mut s.recording_mic);
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Recordings folder").font(font_prop(12.2)).color(ink_sec));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if soft_button(ui, "open_recordings_folder", "Open folder", false, 92.0) {
                                        open_folder = true;
                                    }
                                });
                            });
                            ui.add(
                                TextEdit::singleline(&mut s.recordings_dir)
                                    .desired_width(f32::INFINITY)
                                    .font(font_prop(11.8))
                                    .margin(Margin::symmetric(8, 5)),
                            );
                        }
                        SettingsSection::Appearance => {
                            switch_row(ui, "set_dark_mode", "Dark slate theme", "Switch between Light Frosted (default) and Dark Slate.", &mut s.dark_mode);
                            switch_row(ui, "set_virtual_cursor", "Targeting ring on real cursor", "Highlights real Windows cursor moves & clicks (no fake arrow).", &mut s.virtual_cursor);
                            combo_row(ui, "Cursor speed", "set_cursor_speed", &mut s.cursor_speed, &[
                                ("deliberate", "Deliberate"), ("balanced", "Balanced"), ("fast", "Fast"),
                            ]);
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!("Windows reduced motion: {}", if self.orb_ctrl.reduced_motion { "Enabled (static orb respected)" } else { "Off (subtle state transitions active)" }))
                                    .font(font_prop(11.5))
                                    .color(ink_sec),
                            );
                        }
                        SettingsSection::AiModels => {
                            combo_row(ui, "AI provider", "set_ai_provider", &mut s.ai_provider, &[
                                ("off", "Off (local commands only)"),
                                ("groq", "Groq Free Tier (openai/gpt-oss-20b)"),
                                ("gemini", "Gemini Free Tier (AI Studio + Vision)"),
                                ("openrouter", "OpenRouter (:free models only)"),
                                ("ollama", "Ollama (100% local CPU)"),
                            ]);
                            combo_row(ui, "Reasoning", "set_reasoning", &mut s.reasoning, &[
                                ("none", "None"), ("xlow", "Extra low"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high"), ("max", "Max"),
                            ]);
                            combo_row(ui, "Model speed", "set_model_speed", &mut s.model_speed, &[
                                ("fast", "Default"), ("instant", "Instant"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("pro", "Pro"),
                            ]);
                            if s.ai_provider != "off" {
                                let def_model = ai::default_model(&s.ai_provider);
                                ui.label(RichText::new("Model (blank = free-tier default)").font(font_prop(11.0)).color(ink_sec));
                                ui.add(TextEdit::singleline(&mut s.ai_model).hint_text(def_model).desired_width(f32::INFINITY).font(font_prop(11.8)).margin(Margin::symmetric(8, 5)));
                                if s.ai_provider == "ollama" {
                                    ui.label(RichText::new("Ollama endpoint").font(font_prop(11.0)).color(ink_sec));
                                    ui.add(TextEdit::singleline(&mut s.ai_endpoint).hint_text("http://localhost:11434/api/chat").desired_width(f32::INFINITY).font(font_prop(11.8)).margin(Margin::symmetric(8, 5)));
                                } else {
                                    ui.label(RichText::new("API key (DPAPI encrypted)").font(font_prop(11.0)).color(ink_sec));
                                    let kr = ui.add(TextEdit::singleline(&mut s.ai_api_key).password(true).hint_text("Paste free API key").desired_width(f32::INFINITY).font(font_prop(11.8)).margin(Margin::symmetric(8, 5)));
                                    if kr.changed() {
                                        providers::clear_all_cooldowns();
                                        self.live_quota_exhausted_until = None;
                                        self.screen_sched.paused_quota = false;
                                    }
                                }
                                if s.ai_provider != "gemini" && !s.local_only_mode {
                                    ui.label(RichText::new("Optional Gemini key (screen vision)").font(font_prop(11.0)).color(ink_sec));
                                    let gkr = ui.add(TextEdit::singleline(&mut s.gemini_api_key).password(true).hint_text("GOOGLE_API_KEY (optional)").desired_width(f32::INFINITY).font(font_prop(11.8)).margin(Margin::symmetric(8, 5)));
                                    if gkr.changed() {
                                        providers::clear_cooldown("gemini");
                                        self.live_quota_exhausted_until = None;
                                        self.screen_sched.paused_quota = false;
                                    }
                                }
                                ui.horizontal(|ui| {
                                    if soft_button(ui, "test_ai_speed", "Test speed", false, 100.0) {
                                        self.ai_speed_status = Some("Testing…".to_string());
                                        let tx = self.engine_tx.clone();
                                        let ctx2 = ctx.clone();
                                        let cfg = s.clone();
                                        thread::spawn(move || {
                                            let r = ai::test_connection(&cfg);
                                            let _ = tx.send(EngineMsg::SpeedTest(r));
                                            ctx2.request_repaint();
                                        });
                                    }
                                    if let Some(status) = &self.ai_speed_status {
                                        ui.label(RichText::new(status).font(font_prop(11.0)).color(if status.starts_with("Connected") { OK_GREEN } else { ink_sec }));
                                    }
                                });
                            }
                            ui.add_space(4.0);
                            ui.label(RichText::new("Custom instructions").font(font_prop(11.0)).color(ink_sec));
                            ui.add(TextEdit::multiline(&mut s.custom_instructions).desired_width(f32::INFINITY).desired_rows(2).hint_text("Keep replies concise...").font(font_prop(11.8)).margin(Margin::symmetric(8, 6)));
                        }
                        SettingsSection::Privacy => {
                            switch_row(ui, "set_local_only", "Local-only mode", "Block all cloud requests (local commands & Parakeet only).", &mut s.local_only_mode);
                            switch_row(ui, "set_human_yield", "Yield on user input", "Pause automation immediately when you touch mouse or keyboard.", &mut s.human_yield);
                            switch_row(ui, "set_screen_share", "Screen awareness", "Captures only on command, window switch, or post-action.", &mut s.screen_share_enabled);
                            if s.screen_share_enabled {
                                let mut iv_str = s.screen_share_interval_ms.to_string();
                                combo_row(ui, "Capture interval", "set_screen_interval", &mut iv_str, &[
                                    ("1000", "1s"), ("2000", "2s (default)"), ("3000", "3s"), ("5000", "5s"),
                                ]);
                                if let Ok(v) = iv_str.parse::<u64>() { s.screen_share_interval_ms = v; }
                                ui.label(
                                    RichText::new(format!("Frames: {} sent · {} unchanged skipped · {} sensitive skipped",
                                        self.screen_sched.frames_sent, self.screen_sched.skipped_unchanged, self.screen_sched.skipped_sensitive))
                                        .font(font_prop(10.5))
                                        .color(TEXT_TERTIARY),
                                );
                            }
                            ui.add_space(4.0);
                            ui.label(RichText::new("API keys are encrypted with Windows DPAPI and never logged or committed.").font(font_prop(11.0)).color(TEXT_TERTIARY));
                        }
                        SettingsSection::Performance => {
                            let sync = crate::desktop_state::snapshot();
                            let active_model = self.live.as_ref().map(|l| l.active_model.as_str()).unwrap_or(&self.settings.live_model);
                            let live_state = self.live.as_ref().map(|l| l.state.as_str()).unwrap_or("disconnected");
                            ui.label(RichText::new(format!("Model: {active_model} · BidiGenerateContent WS · state={live_state}")).font(font_mono(10.4)).color(ink));
                            ui.label(RichText::new(format!("Contained panics: {} · Crash log: {}", crate::error::panic_count(), crate::error::crash_log_path().display())).font(font_mono(10.0)).color(ink_sec));
                            if let Some(last_err) = diagnostics::last_error_summary() {
                                ui.label(RichText::new(format!("Last error: {}", truncate_chars(&last_err, 96))).font(font_mono(10.0)).color(ERROR_RED));
                            }
                            let fm = screen_perception::frame_metrics();
                            ui.label(RichText::new(format!("Frames: captured={} · sent={} · acked={} · last={}B · obs_id={} · rev={}", fm.captured, fm.transmitted, fm.acked, fm.last_frame_bytes, fm.last_observation_id, fm.desktop_revision)).font(font_mono(10.0)).color(ink_sec));
                            ui.label(RichText::new(diagnostics::format_perf_summary()).font(font_mono(10.8)).color(ink));
                            ui.label(RichText::new(format!("DesktopState rev={} · sync_events={} · stale_rejections={} · dialogs={}", sync.state_revision, sync.sync_events_total, sync.stale_rejections, sync.open_dialog_count)).font(font_mono(10.5)).color(ink_sec));
                            ui.add_space(6.0);
                            ui.label(RichText::new("Recent diagnostics").font(font_semibold(12.0)).color(ink));
                            ui.label(RichText::new(diagnostics::format_recent(14)).font(font_mono(9.8)).color(ink_sec));
                        }
                        SettingsSection::About => {
                            ui.label(RichText::new("SkyDesk v0.1.0").font(font_semibold(14.0)).color(ink));
                            ui.label(RichText::new("Zero-cost, local-first Windows desktop AI assistant built in Rust.").font(font_prop(12.0)).color(ink_sec));
                            ui.label(RichText::new("Features: DWM 4-corner snapping, ApplicationRegistry (.lnk cwd-safe), WinEvent state sync, UIA & CDP semantic control, Parakeet / Gemini Live voice.").font(font_prop(11.5)).color(ink_sec));
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("Changes save automatically.").font(font_prop(10.5)).color(TEXT_TERTIARY));
                });
        });

        if s != self.settings {
            let old_shortcut = self.settings.launcher_shortcut.clone();
            self.settings = s;
            win::set_virtual_cursor_enabled(self.settings.virtual_cursor);
            input_monitor::set_enabled(self.settings.human_yield);
            self.settings.save();
            if self.settings.launcher_shortcut != old_shortcut {
                self.set_activity(ActivityKind::Info, format!("Launcher shortcut set to {}.", self.settings.shortcut_label()));
            }
        }
        if open_folder {
            let dir = PathBuf::from(&self.settings.recordings_dir);
            let _ = fs::create_dir_all(&dir);
            match std::process::Command::new("explorer.exe").arg(&dir).spawn() {
                Ok(_) => self.set_activity(ActivityKind::Success, format!("Opened recordings folder: {}", dir.display())),
                Err(e) => self.set_activity(ActivityKind::Error, format!("Could not open recordings folder: {e}")),
            }
        }
        if done_clicked {
            self.show_settings = false;
            self.nav_page = NavPage::Home;
        }
    }

    // ------------------------------------------------------------- overlays / menu

    fn render_overlays(&mut self, ctx: &Context, t: f32) {
        let Some(kind) = self.menu else { return };
        let screen = ctx.screen_rect();
        let anchor = Pos2::new(screen.right() - 258.0, screen.top() + 42.0);
        let menu_rect = match kind {
            MenuKind::Main => Rect::from_min_size(anchor, Vec2::new(238.0, 192.0)),
            MenuKind::Reasoning => Rect::from_min_size(anchor, Vec2::new(214.0, 306.0)),
            MenuKind::ModelSpeed => Rect::from_min_size(anchor, Vec2::new(214.0, 272.0)),
            MenuKind::Feedback => Rect::ZERO,
        };

        // Click outside closes the menu (but never on the same click that just opened it).
        let just_opened = self.menu_just_opened;
        self.menu_just_opened = false;
        if kind != MenuKind::Feedback && !just_opened {
            if let (Some(pos), true) = (ctx.pointer_latest_pos(), ctx.input(|i| i.pointer.primary_clicked())) {
                if !menu_rect.contains(pos) {
                    self.menu = None;
                }
            }
        }

        let mut choose_reasoning: Option<&'static str> = None;
        let mut choose_speed: Option<&'static str> = None;
        let mut open_settings = false;
        let mut open_feedback = false;
        let mut quit = false;
        let mut navigate: Option<MenuKind> = None;

        if kind == MenuKind::Feedback {
            self.render_feedback_modal(ctx);
            return;
        }

        let id_base = match kind {
            MenuKind::Main => "menu_main",
            MenuKind::Reasoning => "menu_reasoning",
            MenuKind::ModelSpeed => "menu_speed",
            MenuKind::Feedback => "menu_feedback",
        };

        egui::Area::new(Id::new("ctx_menu_area"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu_rect.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(menu_rect.size(), Sense::hover());
                let p = ui.painter().clone();
                // Frosted white popup with a soft blue shadow.
                p.rect_filled(rect.translate(Vec2::new(0.0, 5.0)).expand(4.0), 16.0, shadow_a(36));
                p.rect_filled(rect.translate(Vec2::new(0.0, 2.0)).expand(1.0), 14.0, shadow_a(30));
                p.rect_filled(rect, 13.0, rgba(0xFA, 0xFD, 0xFF, 250));
                p.rect_stroke(rect, 13.0, Stroke::new(1.0_f32, rgba(88, 150, 236, 90)), StrokeKind::Inside);
                p.line_segment(
                    [Pos2::new(rect.left() + 10.0, rect.top() + 1.2), Pos2::new(rect.right() - 10.0, rect.top() + 1.2)],
                    Stroke::new(1.0_f32, white_a(255)),
                );

                match kind {
                    MenuKind::Main => {
                        let items: [(&str, &str, &str); 5] = [
                            ("reasoning", "Reasoning…", "›"),
                            ("speed", "Model Speed…", "›"),
                            ("settings", "Settings…", "Ctrl+,"),
                            ("feedback", "Submit Feedback…", ""),
                            ("quit", "Quit Skydive", ""),
                        ];
                        for (i, (key, label, hint)) in items.iter().enumerate() {
                            let y = rect.top() + 6.0 + i as f32 * 34.0 + if i >= 3 { 8.0 } else { 0.0 };
                            let item_rect = Rect::from_min_size(Pos2::new(rect.left() + 6.0, y), Vec2::new(rect.width() - 12.0, 32.0));
                            let resp = ui
                                .interact(item_rect, Id::new(format!("{id_base}_{key}")), Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if resp.hovered() {
                                p.rect_filled(item_rect, 8.0, rgba(45, 134, 247, 24));
                            }
                            p.text(Pos2::new(item_rect.left() + 10.0, item_rect.center().y), Align2::LEFT_CENTER, *label, font_prop(12.5), TEXT);
                            if !hint.is_empty() {
                                p.text(Pos2::new(item_rect.right() - 8.0, item_rect.center().y), Align2::RIGHT_CENTER, *hint, font_prop(11.0), TEXT_TERTIARY);
                            }
                            if i == 2 {
                                let sep_y = y + 36.0;
                                p.line_segment(
                                    [Pos2::new(rect.left() + 10.0, sep_y), Pos2::new(rect.right() - 10.0, sep_y)],
                                    Stroke::new(1.0_f32, ink_a(24)),
                                );
                            }
                            if resp.clicked() {
                                match *key {
                                    "reasoning" => navigate = Some(MenuKind::Reasoning),
                                    "speed" => navigate = Some(MenuKind::ModelSpeed),
                                    "settings" => open_settings = true,
                                    "feedback" => open_feedback = true,
                                    "quit" => quit = true,
                                    _ => {}
                                }
                            }
                        }
                    }
                    MenuKind::Reasoning => {
                        let options: [(&str, &str); 9] = [
                            ("none", "None"), ("xlow", "Extra low"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high"), ("2xhigh", "2× high"), ("3xhigh", "3× high"), ("max", "Max"),
                        ];
                        p.text(Pos2::new(rect.left() + 14.0, rect.top() + 18.0), Align2::LEFT_CENTER, "Reasoning", font_semibold(11.0), TEXT_TERTIARY);
                        for (i, (value, label)) in options.iter().enumerate() {
                            let item_rect = Rect::from_min_size(Pos2::new(rect.left() + 6.0, rect.top() + 32.0 + i as f32 * 29.0), Vec2::new(rect.width() - 12.0, 28.0));
                            let resp = ui
                                .interact(item_rect, Id::new(format!("{id_base}_{value}")), Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if resp.hovered() {
                                p.rect_filled(item_rect, 8.0, rgba(45, 134, 247, 24));
                            }
                            let selected = self.settings.reasoning == *value;
                            p.text(Pos2::new(item_rect.left() + 10.0, item_rect.center().y), Align2::LEFT_CENTER, *label, font_prop(12.5), if selected { Color32::from_rgb(0x1B, 0x5E, 0xBF) } else { TEXT });
                            if selected {
                                paint_check(&p, Pos2::new(item_rect.right() - 14.0, item_rect.center().y), ACCENT, 11.0);
                            }
                            if resp.clicked() {
                                choose_reasoning = Some(value);
                            }
                        }
                    }
                    MenuKind::ModelSpeed => {
                        let options: [(&str, &str); 8] = [
                            ("fast", "Default"), ("instant", "Instant"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("extra-high", "Extra high"), ("pro", "Pro"), ("max", "Max"),
                        ];
                        p.text(Pos2::new(rect.left() + 14.0, rect.top() + 18.0), Align2::LEFT_CENTER, "Model Speed", font_semibold(11.0), TEXT_TERTIARY);
                        for (i, (value, label)) in options.iter().enumerate() {
                            let item_rect = Rect::from_min_size(Pos2::new(rect.left() + 6.0, rect.top() + 30.0 + i as f32 * 29.0), Vec2::new(rect.width() - 12.0, 28.0));
                            let resp = ui
                                .interact(item_rect, Id::new(format!("{id_base}_{value}")), Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if resp.hovered() {
                                p.rect_filled(item_rect, 8.0, rgba(45, 134, 247, 24));
                            }
                            let selected = self.settings.model_speed == *value;
                            p.text(Pos2::new(item_rect.left() + 10.0, item_rect.center().y), Align2::LEFT_CENTER, *label, font_prop(12.5), if selected { Color32::from_rgb(0x1B, 0x5E, 0xBF) } else { TEXT });
                            if selected {
                                paint_check(&p, Pos2::new(item_rect.right() - 14.0, item_rect.center().y), ACCENT, 11.0);
                            }
                            if resp.clicked() {
                                choose_speed = Some(value);
                            }
                        }
                    }
                    _ => {}
                }
            });

        if let Some(v) = choose_reasoning {
            self.settings.reasoning = v.to_string();
            self.settings.save();
            self.set_activity(ActivityKind::Info, format!("Reasoning set to {}.", self.settings.reasoning_label()));
            self.menu = None;
        } else if let Some(v) = choose_speed {
            self.settings.model_speed = v.to_string();
            self.settings.save();
            self.set_activity(ActivityKind::Info, format!("Model speed set to {}.", self.settings.model_speed_label()));
            self.menu = None;
        } else if open_settings {
            self.show_settings = true;
            self.menu = None;
        } else if open_feedback {
            self.feedback_saved = None;
            self.menu = Some(MenuKind::Feedback);
        } else if quit {
            self.stop_voice_internal();
            self.menu = None;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else if let Some(next) = navigate {
            self.menu = Some(next);
        }
        let _ = t;
    }

    fn render_feedback_modal(&mut self, ctx: &Context) {
        let mut save = false;
        let mut cancel = false;
        let card_size = Vec2::new(396.0, 244.0);
        egui::Area::new(Id::new("feedback_modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(card_size, Sense::click());
                let p = ui.painter().clone();
                p.rect_filled(rect.translate(Vec2::new(0.0, 8.0)).expand(8.0), 24.0, shadow_a(44));
                p.rect_filled(rect, 18.0, rgba(0xFA, 0xFD, 0xFF, 252));
                p.rect_stroke(rect, 18.0, Stroke::new(1.0_f32, rgba(88, 150, 236, 100)), StrokeKind::Inside);
                p.text(Pos2::new(rect.left() + 18.0, rect.top() + 24.0), Align2::LEFT_CENTER, "Submit Feedback", font_semibold(14.0), TEXT);
                p.text(
                    Pos2::new(rect.left() + 18.0, rect.top() + 44.0),
                    Align2::LEFT_CENTER,
                    "Saved as a local text file and copied to the clipboard.",
                    font_prop(10.8),
                    TEXT_TERTIARY,
                );
                let edit_rect = Rect::from_min_max(Pos2::new(rect.left() + 18.0, rect.top() + 60.0), Pos2::new(rect.right() - 18.0, rect.top() + 160.0));
                ui.put(
                    edit_rect,
                    TextEdit::multiline(&mut self.feedback_text)
                        .desired_width(f32::INFINITY)
                        .desired_rows(4)
                        .hint_text(RichText::new("What worked, what didn't, what you'd like next…").size(12.0).color(TEXT_TERTIARY))
                        .font(font_prop(12.0))
                        .margin(Margin::symmetric(8, 8)),
                );
                let save_rect = Rect::from_min_size(Pos2::new(rect.left() + 18.0, rect.bottom() - 46.0), Vec2::new(128.0, 30.0));
                let cancel_rect = Rect::from_min_size(Pos2::new(save_rect.right() + 8.0, rect.bottom() - 46.0), Vec2::new(72.0, 30.0));
                let save_resp = ui.interact(save_rect, Id::new("feedback_save"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                let cancel_resp = ui.interact(cancel_rect, Id::new("feedback_cancel"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                p.rect_filled(save_rect, 10.0, if save_resp.hovered() { ACCENT_HOVER } else { ACCENT });
                p.text(save_rect.center(), Align2::CENTER_CENTER, "Save feedback", font_semibold(12.0), ACTION_TEXT);
                p.rect_filled(cancel_rect, 10.0, if cancel_resp.hovered() { ink_a(28) } else { ink_a(16) });
                p.text(cancel_rect.center(), Align2::CENTER_CENTER, "Cancel", font_prop(12.0), TEXT);
                if let Some(msg) = &self.feedback_saved {
                    let shown = truncate_to_width(&p, msg, font_prop(10.0), rect.width() - 36.0);
                    p.text(Pos2::new(rect.left() + 18.0, rect.bottom() - 56.0), Align2::LEFT_CENTER, shown, font_prop(10.0), OK_GREEN);
                }
                if save_resp.clicked() {
                    save = true;
                }
                if cancel_resp.clicked() {
                    cancel = true;
                }
            });
        // Clicking outside the modal closes it.
        let screen = ctx.screen_rect();
        let modal_rect = Rect::from_center_size(screen.center(), card_size);
        if let (Some(pos), true) = (ctx.pointer_latest_pos(), ctx.input(|i| i.pointer.any_click())) {
            if !modal_rect.contains(pos) {
                cancel = true;
            }
        }
        if save {
            self.save_feedback(ctx);
        }
        if cancel {
            self.menu = None;
            self.feedback_saved = None;
        }
    }

    fn execute_approved_call(&mut self, ctx: &Context, approved: agent::approval::PendingApproval) {
        let call = approved.call;
        let call_id = call.id.clone();
        let name = call.name.clone();
        let cursor_speed = self.settings.cursor_speed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let tx = self.live_tool_tx.clone();
        let ctx2 = ctx.clone();
        let is_live = approved.source == "live";
        diagnostics::record(0, "approval_granted", true, format!("id={} tool={}", approved.id, name));
        self.set_activity(ActivityKind::Info, format!("Approved {} — executing {}…", approved.id, name));
        thread::spawn(move || {
            let res = agent::tools::execute_tool(&call, &cursor_speed, &cancel, true);
            diagnostics::record(0, "approved_result", res.ok, format!("{} ok={} ver={}", res.name, res.ok, res.verified));
            if is_live {
                let payload = serde_json::json!({
                    "action_id": res.call_id,
                    "ok": res.ok,
                    "verified": res.verified,
                    "tier": res.tier,
                    "moved_physical_cursor": res.moved_physical_cursor,
                    "observation_id": res.observation_id,
                    "output": res.output,
                });
                let _ = tx.send((call_id, name, payload, None));
            }
            ctx2.request_repaint();
        });
        if self.settings.screen_share_enabled {
            self.screen_sched.request_capture_in(self.screen_sched.settle_ms);
        }
    }

    fn poll_live(&mut self, ctx: &Context) {
        // Send completed async Rust tool results back to Gemini Live — ALWAYS sending the
        // guaranteed-fresh post-action ScreenFrame BEFORE the toolResponse when available!
        while let Ok((call_id, name, result, post_frame)) = self.live_tool_rx.try_recv() {
            if let Some(live) = self.live.as_mut() {
                if let Some(frame) = post_frame {
                    let _ = live.send_frame(
                        frame.mime,
                        &frame.base64,
                        &frame.window_title,
                        frame.width,
                        frame.height,
                        frame.monitor.x,
                        frame.monitor.y,
                        frame.monitor.width,
                        frame.monitor.height,
                        &frame.uia_hint,
                    );
                }
                if let Err(e) = live.send_tool_result(&call_id, &name, result) {
                    diagnostics::record(0, "live_tool_send_err", false, &e);
                }
            }
            if agent::controller::is_precision_tool(&name) {
                self.screen_sched.exit_precision_mode();
            }
        }

        let mut events = Vec::new();
        if let Some(live) = self.live.as_ref() {
            while let Ok(ev) = live.rx.try_recv() {
                events.push(ev);
            }
        }

        for ev in events {
            match ev {
                LiveEvent::Ready { model } => {
                    diagnostics::record(0, "live_ready", true, format!("model={model}"));
                }
                LiveEvent::State { state, detail } => {
                    diagnostics::record(0, "live_state", state != "error", format!("{state}: {detail}"));
                    if let Some(live) = self.live.as_mut() {
                        live.state = state.clone();
                    }
                    match state.as_str() {
                        "listening" => {
                            if self.voice_state != VoiceState::Listening {
                                self.voice_started_at = Some(Instant::now());
                                engine::play_cue("start");
                            }
                            self.live_speaking_state = false;
                            self.tts_audio.clear();
                            self.voice_state = VoiceState::Listening;
                            self.set_activity(ActivityKind::Info, "Gemini Live listening — speak naturally.");
                        }
                        "speaking" => {
                            // Separate speaker output state from mic listening state!
                            self.live_speaking_state = true;
                            self.set_activity(ActivityKind::Info, "Gemini Live speaking…");
                        }
                        "connecting" | "reconnecting" => {
                            self.live_speaking_state = false;
                            self.voice_state = VoiceState::Starting;
                            self.set_activity(ActivityKind::Info, format!("Gemini Live {state}…"));
                        }
                        "stopped" => {
                            self.live_speaking_state = false;
                            self.voice_state = VoiceState::Off;
                            self.voice_started_at = None;
                            self.mic_audio.clear();
                            self.tts_audio.clear();
                        }
                        "error" => {
                            self.live_speaking_state = false;
                            self.voice_state = VoiceState::Unavailable;
                            self.last_error_at = Some(Instant::now());
                            self.mic_audio.clear();
                            self.tts_audio.clear();
                            self.set_activity(ActivityKind::Error, format!("Gemini Live error: {detail}"));
                        }
                        _ => {}
                    }
                }
                LiveEvent::AudioLevel { is_output, level } => {
                    let now = Instant::now();
                    if is_output {
                        self.tts_audio.record(level, now);
                    } else {
                        self.mic_audio.record(level, now);
                    }
                }
                LiveEvent::InputTranscript(text) => {
                    // Flush any prior assistant fragment before starting a new user utterance.
                    if !self.live_out_buf.trim().is_empty() {
                        let out_full = std::mem::take(&mut self.live_out_buf);
                        self.live_out_updated_at = None;
                        self.conversations.record_assistant(out_full.trim(), None);
                        self.conversations.save();
                    }
                    if !self.live_in_buf.is_empty() {
                        self.live_in_buf.push(' ');
                    }
                    self.live_in_buf.push_str(text.trim());
                    self.live_in_updated_at = Some(Instant::now());
                    if !crate::task_state::global().current_stage().is_executing() {
                        crate::task_state::global().set_stage(
                            None,
                            crate::task_state::ExecutionStage::Understanding,
                            "Understanding speech…",
                        );
                        self.last_auth_stage_at = Some(Instant::now());
                    }
                    self.set_hud_message(
                        self.live_in_buf.clone(),
                        "You (Live)",
                        MessageSource::Voice,
                        MessagePriority::Normal,
                        Some(hud::CAPTION_MSG_TTL),
                        true,
                    );

                    // Incremental execution-first pipeline: as soon as a safe reversible app-launch
                    // phrase is recognized mid-utterance (e.g. "Open OBS Studio and then..."),
                    // resolve & prepare/launch in the background without waiting for TurnComplete!
                    if let Some(prep_app) = self.live_intent.update_partial(&self.live_in_buf) {
                        let rev = self.live_intent.revision;
                        let cancel = agent::controller::global().cancel_token();
                        diagnostics::record(0, "incremental_prep", true, format!("rev={rev} app='{prep_app}'"));
                        self.set_activity(ActivityKind::Info, format!("Preparing {prep_app}…"));
                        thread::spawn(move || {
                            let res = {
                                let mut reg = crate::app_registry::global().lock().unwrap_or_else(|e| e.into_inner());
                                reg.open_app(&prep_app, &cancel)
                            };
                            diagnostics::record(
                                0,
                                "incremental_prep_done",
                                res.ok,
                                format!("rev={rev} app='{prep_app}' action={} verified={} wd='{}' {}ms",
                                    res.action, res.verified, res.working_dir, res.elapsed_ms),
                            );
                        });
                    }

                    // Spoken approval ONLY when a real unexpired pending action exists.
                    if let Some(pending) = self.approvals.active().cloned() {
                        if agent::approval::is_explicit_approval(&text) {
                            if let Some(consumed) = self.approvals.consume_approve(&pending.id) {
                                self.execute_approved_call(ctx, consumed);
                                continue;
                            }
                        } else if agent::approval::is_explicit_denial(&text) {
                            let _ = self.approvals.deny(&pending.id);
                            self.set_activity(ActivityKind::Info, format!("Denied action {}.", pending.id));
                            continue;
                        }
                    }
                    // Debounced event-driven perception: at most 1 frame per 4.5 s while speaking
                    // (prevents streaming word chunks from burning 5-10 JPEGs per sentence!).
                    if self.settings.screen_share_enabled && !self.settings.local_only_mode {
                        self.screen_sched.request_transcript_capture();
                    }
                }
                LiveEvent::OutputTranscript(text) => {
                    if !self.live_in_buf.trim().is_empty() {
                        let in_full = std::mem::take(&mut self.live_in_buf);
                        self.live_in_updated_at = None;
                        self.conversations.record_user(in_full.trim(), None);
                        self.conversations.save();
                    }
                    if !self.live_out_buf.is_empty() {
                        self.live_out_buf.push(' ');
                    }
                    self.live_out_buf.push_str(text.trim());
                    self.live_out_updated_at = Some(Instant::now());
                    self.set_hud_message(
                        self.live_out_buf.clone(),
                        "Gemini Live",
                        MessageSource::Tts,
                        MessagePriority::Normal,
                        Some(hud::CAPTION_MSG_TTL),
                        true,
                    );
                }
                LiveEvent::TurnComplete => {
                    self.live_intent.reset();
                    self.live_in_updated_at = None;
                    self.live_out_updated_at = None;
                    self.live_speaking_state = false;
                    self.tts_audio.clear();
                    if !self.live_in_buf.trim().is_empty() {
                        let in_full = std::mem::take(&mut self.live_in_buf);
                        self.conversations.record_user(in_full.trim(), None);
                        self.conversations.save();
                    }
                    if !self.live_out_buf.trim().is_empty() {
                        let out_full = std::mem::take(&mut self.live_out_buf);
                        self.conversations.record_assistant(out_full.trim(), None);
                        self.conversations.save();
                    }
                }
                LiveEvent::Interrupted => {
                    self.live_out_updated_at = None;
                    self.live_speaking_state = false;
                    self.tts_audio.clear();
                    if !self.live_out_buf.trim().is_empty() {
                        let out_full = std::mem::take(&mut self.live_out_buf);
                        self.conversations.record_assistant(out_full.trim(), None);
                        self.conversations.save();
                    }
                    diagnostics::record(0, "live_interrupted", true, "Playback cleared");
                    if crate::task_state::global().current_stage().is_executing() {
                        crate::task_state::global().cancel(None, "Interrupted by you");
                        self.last_auth_stage_at = Some(Instant::now());
                    }
                    self.set_activity(ActivityKind::Info, "Interrupted — listening.");
                }
                LiveEvent::ToolCall { call_id, name, args } => {
                    diagnostics::record(0, "live_tool_call", true, format!("{name} id={call_id}"));

                    // High-level independent local computer-use delegation protocol:
                    // returns immediately while local DAG workers execute autonomously!
                    if execution::is_delegation_tool(&name) {
                        let opts = execution::worker::WorkerExecOptions {
                            cursor_speed: self.settings.cursor_speed.clone(),
                            typing_mode: self.settings.typing_mode.clone(),
                            typing_delay_ms: self.settings.typing_delay_ms,
                            scroll_default_notches: self.settings.scroll_default_notches,
                            auto_approve_low_risk: !self.settings.confirm_risky_actions,
                        };
                        let res_json = match execution::execute_delegation_tool(&name, &args, opts) {
                            Ok(v) => v,
                            Err(e) => serde_json::json!({"ok": false, "error": e}),
                        };
                        diagnostics::record(0, "exec_delegation_call", res_json["ok"].as_bool().unwrap_or(false), format!("{name}"));
                        if let Some(live) = self.live.as_mut() {
                            let _ = live.send_tool_result(&call_id, &name, res_json);
                        }
                        continue;
                    }

                    // Route `plan_task` & `update_step` through the SAME persistent TaskLedger as typed commands!
                    if name == "plan_task" {
                        let parsed_steps: Vec<(String, String, bool)> = args
                            .get("steps")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|item| {
                                        let d = item.get("description").and_then(|x| x.as_str())?;
                                        let p = item.get("expected").and_then(|x| x.as_str()).unwrap_or("verified");
                                        let risky = item.get("risky").and_then(|x| x.as_bool()).unwrap_or(false);
                                        Some((d.to_string(), p.to_string(), risky))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let count = parsed_steps.len();
                        self.task_ledger.replace_plan(parsed_steps);
                        self.task_ledger.active_app = win::foreground_window_title();
                        self.task_ledger.save();
                        if let Some(live) = self.live.as_mut() {
                            let _ = live.send_tool_result(&call_id, &name, serde_json::json!({"ok": true, "steps": count}));
                        }
                        continue;
                    }
                    if name == "update_step" {
                        let sid = args.get("step_id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let st = args.get("status").and_then(|v| v.as_str()).unwrap_or("");
                        let obs = args.get("observation").and_then(|v| v.as_str()).unwrap_or("");
                        let ver = args.get("verified").and_then(|v| v.as_bool()).unwrap_or(false);
                        match st {
                            "completed" => {
                                self.task_ledger.record_step_outcome(sid, true, ver, obs, if ver { "verified" } else { "unverified" });
                            }
                            "blocked" => {
                                self.task_ledger.mark_blocked(sid, obs);
                            }
                            "failed" => {
                                self.task_ledger.record_step_outcome(sid, false, false, obs, "failed");
                            }
                            _ => {}
                        }
                        self.task_ledger.save();
                        if let Some(live) = self.live.as_mut() {
                            let _ = live.send_tool_result(
                                &call_id,
                                &name,
                                serde_json::json!({"ok": true, "ledger": self.task_ledger.honest_summary()}),
                            );
                        }
                        continue;
                    }

                    let call = agent::tools::ToolCall {
                        id: call_id.clone(),
                        name: name.clone(),
                        arguments: args.clone(),
                    };

                    // Serialized DesktopActionController admission gate: prevents parallel execution,
                    // duplicate tab/click bursts, stale-observation retries, and oscillation loops!
                    let is_mut = agent::controller::is_mutating_tool(&name);
                    let exec_id = match agent::controller::global().try_admit(&name, &args, true) {
                        agent::controller::Admission::Execute { exec_id }
                        | agent::controller::Admission::ReadOnly { exec_id } => exec_id,
                        agent::controller::Admission::RejectDuplicate { reason }
                        | agent::controller::Admission::RejectBusy { reason, .. }
                        | agent::controller::Admission::RejectStale { reason, .. } => {
                            if let Some(live) = self.live.as_mut() {
                                let _ = live.send_tool_result(
                                    &call_id,
                                    &name,
                                    serde_json::json!({
                                        "executed": false,
                                        "observed": false,
                                        "ok": false,
                                        "verified": false,
                                        "verification_state": "failed",
                                        "blocked_by": "action_controller",
                                        "output": reason,
                                    }),
                                );
                            }
                            continue;
                        }
                        agent::controller::Admission::RejectCancelled => {
                            if let Some(live) = self.live.as_mut() {
                                let _ = live.send_tool_result(
                                    &call_id,
                                    &name,
                                    serde_json::json!({
                                        "executed": false,
                                        "observed": false,
                                        "ok": false,
                                        "verified": false,
                                        "verification_state": "failed",
                                        "output": "Cancelled by emergency stop.",
                                    }),
                                );
                            }
                            continue;
                        }
                    };

                    // One-time Rust-enforced approval gate for consequential actions.
                    if self.settings.confirm_risky_actions
                        && agent::tools::permission_for_tool(&call) == PermissionLevel::ConfirmRequired
                    {
                        if is_mut {
                            agent::controller::global().release(exec_id, 0, true);
                        }
                        let reason = format!("Consequential action `{}` with {}", call.name, call.arguments);
                        let pending = self.approvals.create(call.clone(), reason.clone(), "live");
                        crate::task_state::global().set_stage(None, crate::task_state::ExecutionStage::Waiting, format!("Approval needed: {}", call.name));
                        self.last_auth_stage_at = Some(Instant::now());
                        diagnostics::record(exec_id, "approval_created", true, format!("id={} tool={}", pending.id, call.name));
                        self.set_activity(ActivityKind::Warn, format!("Approve `{}`? Click Approve or say yes.", call.name));
                        if let Some(live) = self.live.as_mut() {
                            let _ = live.send_tool_result(
                                &call_id,
                                &name,
                                serde_json::json!({
                                    "execution_id": exec_id,
                                    "executed": false,
                                    "observed": false,
                                    "ok": false,
                                    "verified": false,
                                    "verification_state": "not_observed",
                                    "awaiting_approval": true,
                                    "approval_id": pending.id,
                                    "output": format!("AWAITING_CONFIRMATION ({}): ask user to click Approve or say yes.", pending.id),
                                }),
                            );
                        }
                        continue;
                    }

                    let cursor_speed = self.settings.cursor_speed.clone();
                    let typing_mode = self.settings.typing_mode.clone();
                    let typing_delay_ms = self.settings.typing_delay_ms;
                    let scroll_default = self.settings.scroll_default_notches;
                    let settle_ms = self.settings.action_settle_ms.clamp(120, 1200);
                    let monitor_idx = self.settings.screen_share_monitor;
                    let share_screen = self.settings.screen_share_enabled && !self.settings.local_only_mode;
                    let allow_risky = !self.settings.confirm_risky_actions;
                    let cancel = agent::controller::global().cancel_token();
                    let tx = self.live_tool_tx.clone();
                    let ctx2 = ctx.clone();
                    let needs_obs = agent::tools::needs_post_action_observation(&name);
                    let live_stage = crate::task_state::ExecutionStage::classify_tool(&name);
                    crate::task_state::global().set_stage(
                        None,
                        live_stage,
                        crate::task_state::ExecutionStage::detail_for_tool(&name),
                    );
                    self.last_auth_stage_at = Some(Instant::now());
                    if is_mut && agent::controller::is_precision_tool(&name) && share_screen {
                        self.screen_sched.enter_precision_mode(8, self.settings.precision_capture_fps);
                    }
                    thread::spawn(move || {
                        // RAII guard ensures lock release even on error, timeout, or panic!
                        let guard = if is_mut {
                            Some(agent::controller::global().guard(exec_id))
                        } else {
                            None
                        };
                        let res = agent::tools::execute_tool_with_opts(
                            &call,
                            &cursor_speed,
                            &typing_mode,
                            typing_delay_ms,
                            scroll_default,
                            &cancel,
                            allow_risky,
                        );

                        // Strict EXECUTE -> SETTLE -> OBSERVE -> VERIFY ordering:
                        // Capture screenshot ONLY AFTER the desktop action finished and UI settled!
                        let mut obs_id = res.observation_id;
                        let mut observed = res.observed;
                        let mut post_frame: Option<screen_perception::ScreenFrame> = None;
                        let mut uia_summary = String::new();
                        let mut obs_error = String::new();
                        if is_mut {
                            if needs_obs && share_screen {
                                crate::task_state::global().set_stage(None, crate::task_state::ExecutionStage::Verifying, format!("Verifying {}…", call.name));
                                thread::sleep(Duration::from_millis(settle_ms));
                                let (obs, frame) = screen_perception::capture_post_action_observation(
                                    exec_id,
                                    monitor_idx,
                                    screen_perception::DEFAULT_MAX_FRAME_DIM,
                                    screen_perception::DEFAULT_JPEG_QUALITY,
                                    true,
                                );
                                obs_id = obs.observation_id;
                                observed = obs.capture_ok;
                                uia_summary = obs.uia_summary;
                                obs_error = obs.capture_error;
                                post_frame = frame;
                                if let Some(g) = guard {
                                    g.finish(obs_id, obs.capture_ok);
                                }
                                if obs.capture_ok {
                                    agent::controller::global().record_observation(exec_id, obs_id, true);
                                } else {
                                    agent::controller::global().acknowledge_failed_observation(exec_id);
                                }
                            } else if let Some(g) = guard {
                                g.finish(obs_id, true);
                                agent::controller::global().record_observation(exec_id, obs_id, true);
                            }
                        }

                        let ver_state = if !res.ok {
                            if is_mut {
                                agent::controller::global().record_failure(&res.name, &call.arguments);
                            }
                            crate::task_state::global().record_error(&res.output);
                            let fail_cat = agent::intent_engine::classify_failure(&res.output);
                            let allowed = crate::task_state::global().enter_recovery(
                                None,
                                fail_cat.as_str(),
                                &res.output,
                                fail_cat.recovery_strategy(&res.name),
                            );
                            if allowed { "failed" } else { "recovery_exhausted" }
                        } else if res.verified {
                            crate::task_state::global().record_action_completed(res.name.clone(), true);
                            crate::task_state::global().finish_verified(None, format!("{} verified", res.name));
                            "verified"
                        } else if observed {
                            crate::task_state::global().record_action_completed(res.name.clone(), false);
                            crate::task_state::global().exit_recovery(
                                crate::task_state::ExecutionStage::Verifying,
                                format!("Checking {} result…", res.name),
                            );
                            "unverified"
                        } else {
                            crate::task_state::global().record_action_completed(res.name.clone(), false);
                            "not_observed"
                        };
                        let auth_now = crate::task_state::global().snapshot();
                        diagnostics::record(
                            exec_id,
                            "live_tool_result",
                            res.ok,
                            format!(
                                "{} exec=#{exec_id} tier={} moved_mouse={} ok={} obs={}({obs_id}) ver={ver_state} stage={} {}ms",
                                res.name, res.tier, res.moved_physical_cursor, res.ok, observed, auth_now.stage.as_str(), res.elapsed_ms
                            ),
                        );
                        let payload = serde_json::json!({
                            "action_id": res.call_id,
                            "execution_id": exec_id,
                            "executed": res.executed,
                            "observed": observed,
                            "verified": res.verified,
                            "verification_state": ver_state,
                            "current_stage": auth_now.stage.as_str(),
                            "stage_label": auth_now.stage.label(),
                            "ok": res.ok,
                            "tier": res.tier,
                            "moved_physical_cursor": res.moved_physical_cursor,
                            "observation_id": obs_id,
                            "observation_error": obs_error,
                            "uia_summary": uia_summary,
                            "output": res.output,
                            "items": res.items,
                            "elapsed_ms": res.elapsed_ms,
                        });
                        let _ = tx.send((call_id, name, payload, post_frame));
                        ctx2.request_repaint();
                    });
                }
                LiveEvent::SessionWarning { remaining_secs } => {
                    let msg = format!("Gemini Live session limit in {} min.", (remaining_secs + 59) / 60);
                    diagnostics::record(0, "live_warning", true, &msg);
                    self.set_activity(ActivityKind::Warn, msg);
                }
                LiveEvent::SessionLimitReached { elapsed_secs } => {
                    let msg = format!("Gemini Live reached max session limit ({} min). Stopping gracefully.", elapsed_secs / 60);
                    diagnostics::record(0, "live_limit", true, &msg);
                    self.live = None;
                    self.voice_state = VoiceState::Off;
                    self.voice_started_at = None;
                    self.set_activity(ActivityKind::Warn, msg);
                }
                LiveEvent::QuotaExhausted(detail) => {
                    self.screen_sched.paused_quota = true;
                    self.screen_live_active = false;
                    self.live_quota_exhausted_until = Some(Instant::now() + Duration::from_secs(300));
                    if !self.live_out_buf.trim().is_empty() {
                        let out_full = std::mem::take(&mut self.live_out_buf);
                        self.conversations.record_assistant(out_full.trim(), None);
                        self.conversations.save();
                    }
                    let msg = format!(
                        "Gemini Live rejected/quota hit (no silent fallback) — {detail}"
                    );
                    diagnostics::record(0, "live_quota_exhausted", false, &msg);
                    self.live = None;
                    self.voice_state = VoiceState::Unavailable;
                    self.voice_started_at = None;
                    self.live_speaking_state = false;
                    self.live_in_buf.clear();
                    self.live_in_updated_at = None;
                    self.live_out_buf.clear();
                    self.live_out_updated_at = None;
                    self.mic_audio.clear();
                    self.tts_audio.clear();
                    self.last_error_at = Some(Instant::now());
                    self.set_hud_message(
                        format!("Gemini Live stopped: {detail}"),
                        "Gemini Live Error",
                        MessageSource::Error,
                        MessagePriority::Critical,
                        Some(hud::ERROR_MSG_TTL),
                        true,
                    );
                    self.set_activity(ActivityKind::Warn, msg);
                }
                LiveEvent::FrameAck { frames_sent, mime } => {
                    screen_perception::record_frame_acked();
                    diagnostics::record(0, "screen_frame_sent", true, format!("frame #{frames_sent} ({mime})"));
                }
                LiveEvent::FrameError(detail) => {
                    diagnostics::record(0, "screen_frame_err", false, &detail);
                }
                LiveEvent::Latency { stage, ms } => {
                    diagnostics::record(0, "live_latency", true, format!("{stage}={ms}ms"));
                }
                LiveEvent::AuthError(detail) => {
                    let msg = format!("Gemini Live authentication error — {detail}");
                    diagnostics::record(0, "live_auth_error", false, &msg);
                    self.live = None;
                    self.voice_state = VoiceState::Unavailable;
                    self.voice_started_at = None;
                    self.live_speaking_state = false;
                    self.live_in_buf.clear();
                    self.live_in_updated_at = None;
                    self.live_out_buf.clear();
                    self.live_out_updated_at = None;
                    self.mic_audio.clear();
                    self.tts_audio.clear();
                    self.last_error_at = Some(Instant::now());
                    self.set_activity(ActivityKind::Error, msg);
                }
                LiveEvent::Error(detail) => {
                    diagnostics::record(0, "live_error", false, &detail);
                    self.last_error_at = Some(Instant::now());
                    self.set_activity(ActivityKind::Error, format!("Gemini Live: {detail}"));
                }
                LiveEvent::Ack { ok, detail, .. } if !ok && !detail.is_empty() => {
                    diagnostics::record(0, "live_ack_err", false, &detail);
                }
                LiveEvent::Exited => {
                    if self.live.is_some() {
                        diagnostics::record(0, "live_exited", false, "Gemini Live worker exited");
                        self.live = None;
                        self.live_speaking_state = false;
                        self.live_in_buf.clear();
                        self.live_in_updated_at = None;
                        self.live_out_buf.clear();
                        self.live_out_updated_at = None;
                        self.mic_audio.clear();
                        self.tts_audio.clear();
                        if matches!(self.voice_state, VoiceState::Starting | VoiceState::Listening) {
                            self.voice_state = VoiceState::Off;
                            self.voice_started_at = None;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn poll_screen_perception(&mut self) {
        // Persist completed async UIA coordinate hints until the next snapshot for the same window.
        while let Ok((win_title, hint)) = self.screen_hint_rx.try_recv() {
            self.last_uia_hint_window = win_title;
            self.last_uia_hint = hint;
        }
        let can_send = self.settings.screen_share_enabled
            && !self.settings.local_only_mode
            && self.live.as_ref().is_some_and(|l| l.state == "listening" || l.state == "speaking");
        self.screen_live_active = can_send && !self.screen_sched.paused_quota;
        if !can_send {
            return;
        }
        self.screen_sched.event_driven = !self.settings.continuous_vision_enabled;
        if self.settings.continuous_vision_enabled {
            let ms = (1000.0 / self.settings.continuous_vision_fps.clamp(0.25, 2.0)).round() as u64;
            self.screen_sched.set_interval_ms(ms);
        } else {
            self.screen_sched.set_interval_ms(self.settings.screen_share_interval_ms);
        }
        self.screen_sched.monitor_index = self.settings.screen_share_monitor;
        match self.screen_sched.poll_next(false) {
            Ok(Some(frame)) => {
                // Grab a quick warm UIA control coordinate summary on a background thread
                // so the UI stays 60fps AND the next snapshot has exact (norm_x, norm_y) centers!
                let mon_clone = frame.monitor.clone();
                let tx = self.screen_hint_tx.clone();
                let fg_title = frame.window_title.clone();
                let live_hint = if !self.last_uia_hint.is_empty() && self.last_uia_hint_window == fg_title {
                    self.last_uia_hint.clone()
                } else {
                    String::new()
                };
                if !fg_title.is_empty() && fg_title != "SkyDesk" && fg_title != "SkyDesk Cursor" {
                    let win_for_tx = fg_title.clone();
                    thread::spawn(move || {
                        if let Ok(raw) = crate::uia_worker::snapshot(24) {
                            let h = crate::screen_perception::format_uia_coord_hint(&raw, &mon_clone, 24);
                            if !h.is_empty() {
                                let _ = tx.send((win_for_tx, h));
                            }
                        }
                    });
                }
                if let Some(live) = self.live.as_mut() {
                    screen_perception::record_frame_captured(frame.byte_len);
                    if let Err(e) = live.send_frame(
                        frame.mime,
                        &frame.base64,
                        &frame.window_title,
                        frame.width,
                        frame.height,
                        frame.monitor.x,
                        frame.monitor.y,
                        frame.monitor.width,
                        frame.monitor.height,
                        &live_hint,
                    ) {
                        diagnostics::record(0, "screen_send_err", false, &e);
                    } else {
                        screen_perception::record_frame_transmitted();
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                diagnostics::record(0, "screen_cap_err", false, &e);
            }
        }
    }

    fn poll_tts(&mut self) {
        let mut events = Vec::new();
        if let Some(tts) = self.tts.as_mut() {
            events = tts.poll_events();
        }
        for ev in events {
            match ev {
                voice::TtsEvent::Ready(backend) => {
                    diagnostics::record(0, "tts_ready", true, format!("backend={backend}"));
                }
                voice::TtsEvent::Pong(id, backend) => {
                    diagnostics::record(0, "tts_pong", true, format!("id={id} backend={backend}"));
                }
                voice::TtsEvent::Status { backend, voice } => {
                    diagnostics::record(0, "tts_status", true, format!("backend={backend} voice={voice}"));
                }
                voice::TtsEvent::Started { id, .. } => {
                    diagnostics::record(0, "tts_started", true, format!("id={id} speaking"));
                }
                voice::TtsEvent::Level(lvl) => {
                    self.tts_audio.record(lvl, Instant::now());
                }
                voice::TtsEvent::Finished(id) => {
                    self.tts_audio.clear();
                    diagnostics::record(0, "tts_finished", true, format!("id={id} completed"));
                }
                voice::TtsEvent::Stopped(id) => {
                    self.tts_audio.clear();
                    diagnostics::record(0, "tts_stopped", true, format!("id={id} interrupted/stopped"));
                }
                voice::TtsEvent::Error { id, message } => {
                    self.tts_audio.clear();
                    diagnostics::record(0, "tts_error", false, format!("id={id} {message}"));
                    self.set_activity(ActivityKind::Warn, format!("Speech error: {message}"));
                }
                voice::TtsEvent::Exited => {
                    self.tts_audio.clear();
                    diagnostics::record(0, "tts_exited", false, "TTS worker exited");
                    self.tts = None;
                }
            }
        }
    }

    fn poll_execution_events(&mut self) {
        let evs = execution::global().recent_events(self.last_exec_event_seq, 12);
        let shared = crate::task_state::global();
        for ev in evs {
            self.last_exec_event_seq = self.last_exec_event_seq.max(ev.seq);
            self.last_auth_stage_at = Some(Instant::now());
            match ev.kind {
                execution::TaskEventKind::TaskCreated | execution::TaskEventKind::PlanCreated => {
                    shared.set_stage(None, crate::task_state::ExecutionStage::Thinking, ev.message.clone());
                    self.set_activity(ActivityKind::Info, ev.message);
                }
                execution::TaskEventKind::ObservationUpdated => {
                    shared.record_observation(&ev.message);
                    shared.set_stage(None, crate::task_state::ExecutionStage::Observing, ev.message.clone());
                    self.set_activity(ActivityKind::Info, ev.message);
                }
                execution::TaskEventKind::WorkerStarted | execution::TaskEventKind::ActionStarted => {
                    shared.set_stage(None, crate::task_state::ExecutionStage::Working, ev.message.clone());
                    if !matches!(ev.kind, execution::TaskEventKind::ActionStarted) {
                        self.set_activity(ActivityKind::Info, ev.message);
                    }
                }
                execution::TaskEventKind::ActionCompleted => {
                    shared.record_action_completed(ev.message.clone(), true);
                    shared.set_stage(None, crate::task_state::ExecutionStage::Verifying, ev.message.clone());
                    self.set_activity(ActivityKind::Info, ev.message);
                }
                execution::TaskEventKind::TaskResumed | execution::TaskEventKind::TaskRedirected => {
                    shared.set_stage(None, crate::task_state::ExecutionStage::Thinking, ev.message.clone());
                    self.set_activity(ActivityKind::Info, ev.message);
                }
                execution::TaskEventKind::RecoveryStarted => {
                    shared.set_stage(None, crate::task_state::ExecutionStage::Recovering, ev.message.clone());
                    self.set_activity(ActivityKind::Warn, ev.message);
                }
                execution::TaskEventKind::UserInterventionDetected
                | execution::TaskEventKind::ApprovalRequired
                | execution::TaskEventKind::TaskPaused => {
                    shared.set_stage(None, crate::task_state::ExecutionStage::Waiting, ev.message.clone());
                    self.set_activity(ActivityKind::Warn, ev.message.clone());
                    if matches!(ev.kind, execution::TaskEventKind::ApprovalRequired) {
                        self.set_hud_message(
                            ev.message,
                            "Approval Needed",
                            MessageSource::System,
                            MessagePriority::Critical,
                            None,
                            true,
                        );
                    }
                }
                execution::TaskEventKind::TaskCancelled => {
                    shared.cancel(None, ev.message.clone());
                    self.set_activity(ActivityKind::Warn, ev.message);
                }
                execution::TaskEventKind::TaskCompleted => {
                    shared.finish_verified(None, ev.message.clone());
                    self.last_completed_at = Some(Instant::now());
                    self.set_activity(ActivityKind::Success, ev.message.clone());
                    self.set_hud_message(
                        ev.message,
                        "SkyDesk",
                        MessageSource::Runtime,
                        MessagePriority::Normal,
                        Some(hud::RUNTIME_MSG_TTL),
                        true,
                    );
                }
                execution::TaskEventKind::TaskFailed => {
                    shared.fail(None, ev.message.clone());
                    self.last_error_at = Some(Instant::now());
                    self.set_activity(ActivityKind::Error, ev.message.clone());
                    self.set_hud_message(
                        ev.message,
                        "Error",
                        MessageSource::Error,
                        MessagePriority::Critical,
                        Some(hud::ERROR_MSG_TTL),
                        true,
                    );
                }
            }
        }
    }
}

impl eframe::App for SkyDeskApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Pure transparent clear so Windows 11 floating HUD never flashes a dark/black rectangle!
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            static DWM_APPLIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !DWM_APPLIED.load(std::sync::atomic::Ordering::Relaxed) && win::remove_dwm_border_for_pid() > 0 {
                DWM_APPLIED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        self.poll_screenshot(ctx);
        let t = self.now_t();
        self.poll_engine(ctx);
        self.poll_voice(ctx);
        self.poll_live(ctx);
        self.poll_screen_perception();
        self.poll_tts();
        self.poll_execution_events();
        for note in crate::timer::drain_notifications() {
            self.set_activity(ActivityKind::Success, note.clone());
            self.set_hud_message(
                note,
                "Timer",
                MessageSource::System,
                MessagePriority::High,
                Some(Duration::from_secs(12)),
                true,
            );
        }
        self.poll_global_input(ctx);
        self.handle_composer_keys(ctx);

        let now = Instant::now();
        self.hud_msg.expire(now);
        let pres = self.compute_hud_presentation(now);

        CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::TRANSPARENT))
            .show(ctx, |ui| {
                self.render_root(ui, ctx, t, &pres);
            });
        self.render_overlays(ctx, t);

        // Idle CPU hygiene: NEVER spin a 30 FPS repaint loop while Ready & settled!
        let active_exec = execution::global().active_task().is_some();
        let active_anim = pres.wants_animation_frames(self.orb_ctrl.reduced_motion)
            || self.orb_ctrl.needs_repaint()
            || active_exec
            || self.last_submit.map(|s| s.elapsed().as_secs_f32() < 0.6).unwrap_or(false);
        if active_anim {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if let Some(delay) = pres.next_expiry {
            ctx.request_repaint_after(delay + Duration::from_millis(24));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_voice_internal();
        self.tts = None;
        crate::uia_worker::shutdown();
        crate::browser::shutdown();
    }
}

// ------------------------------------------------------------------ free helpers

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// Shortens text cleanly on a word boundary so active messages never slice mid-word.
fn smart_shorten_words(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out = String::new();
    for word in trimmed.split_whitespace() {
        let next_len = if out.is_empty() {
            word.chars().count()
        } else {
            out.chars().count() + 1 + word.chars().count()
        };
        if next_len > max_chars.saturating_sub(1) {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        trimmed.chars().take(max_chars.saturating_sub(1)).collect::<String>() + "…"
    } else {
        out + "…"
    }
}

fn truncate_to_width(painter: &egui::Painter, text: &str, font: FontId, max_w: f32) -> String {
    if painter.layout_no_wrap(text.to_string(), font.clone(), TEXT).size().x <= max_w {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + "…";
        if painter.layout_no_wrap(candidate.clone(), font.clone(), TEXT).size().x <= max_w {
            return candidate;
        }
    }
    "…".to_string()
}

fn visual_line_count(text: &str, chars_per_line: usize) -> usize {
    if text.is_empty() {
        return 1;
    }
    let mut total = 0usize;
    for line in text.split('\n') {
        let count = line.chars().count();
        total += ((count.max(1) + chars_per_line.saturating_sub(1)) / chars_per_line.max(1)).max(1);
    }
    total.max(1)
}

fn now_label() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let sod = secs % 86_400;
    format!("{:02}:{:02}:{:02}", sod / 3600, (sod % 3600) / 60, sod % 60)
}

fn save_task_recording(dir_str: &str, task_id: u64, tasks: &[TaskRecord]) {
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        return;
    };
    let dir = PathBuf::from(dir_str);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = dir.join(format!("task-{:03}-{stamp}.log", task.id));
    let mut body = format!("Task {:03} · {}\nPrompt: {}\nTime: {}\n\n", task.id, task.title, task.prompt, task.time);
    for line in &task.log {
        body.push_str(line);
        body.push('\n');
    }
    if !task.notes.is_empty() {
        body.push_str("\nNotes:\n");
        for note in &task.notes {
            body.push_str(&format!("- {note}\n"));
        }
    }
    let _ = fs::write(path, body);
}

fn epoch_millis() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

impl TaskRecord {
    fn id_label(&self) -> String {
        format!("task {:03}", self.id + 1)
    }
}

fn welcome_task() -> TaskRecord {
    TaskRecord {
        id: 0,
        title: "Welcome".to_string(),
        prompt: "Control your computer by speaking or typing.".to_string(),
        status: TaskStatus::Done,
        time: now_label(),
        log: vec![
            "Ready. Type a command above, then press Enter or click the mic.".to_string(),
            "Voice is local: Windows' own speech engine, no account or key needed.".to_string(),
            "Try: open notepad · type hello world · scroll down 4 · volume up".to_string(),
            "More: screenshot · note buy milk · search for golden retrievers · time".to_string(),
            "Right-click or the gear: Reasoning, Model Speed, Settings, Feedback.".to_string(),
        ],
        notes: vec![],
    }
}

fn load_tasks() -> Vec<TaskRecord> {
    match fs::read_to_string(settings::notes_path()) {
        Ok(text) => serde_json::from_str::<Vec<TaskRecord>>(&text).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn configure_fonts(ctx: &Context) {
    use egui::{FontData, FontDefinitions, FontFamily as FF};
    let mut fonts = FontDefinitions::default();
    let mut add = |key: &str, paths: &[&str]| -> bool {
        for path in paths {
            if let Ok(bytes) = fs::read(path) {
                fonts.font_data.insert(key.to_string(), std::sync::Arc::new(FontData::from_owned(bytes)));
                return true;
            }
        }
        false
    };
    let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    let dir = PathBuf::from(win).join("Fonts");
    let p = |name: &str| dir.join(name).to_string_lossy().to_string();
    let has_segoe = add("segoe", &[&p("segoeui.ttf")]);
    let has_semibold = add("seguisb", &[&p("seguisb.ttf"), &p("segoeuib.ttf")]);
    let has_consolas = add("consolas", &[&p("consola.ttf")]);
    let _ = add("symbols", &[&p("seguisym.ttf")]);
    let has_cjk = add("cjk", &[&p("YuGothR.ttc"), &p("msyh.ttc"), &p("malgun.ttf"), &p("simsun.ttc")]);

    if has_segoe {
        if let Some(list) = fonts.families.get_mut(&FF::Proportional) {
            list.insert(0, "segoe".to_string());
        }
    }
    if has_cjk {
        if let Some(list) = fonts.families.get_mut(&FF::Proportional) {
            list.push("cjk".to_string());
        }
    }
    if has_consolas {
        if let Some(list) = fonts.families.get_mut(&FF::Monospace) {
            list.insert(0, "consolas".to_string());
        }
    }
    if has_segoe || has_semibold {
        let mut family = Vec::new();
        if has_semibold {
            family.push("seguisb".to_string());
        }
        if has_segoe {
            family.push("segoe".to_string());
        }
        if fonts.font_data.contains_key("symbols") {
            family.push("symbols".to_string());
        }
        // Keep egui's emoji fallback at the end.
        if let Some(defaults) = fonts.families.get(&FF::Proportional) {
            for f in defaults.clone() {
                if !family.contains(&f) {
                    family.push(f);
                }
            }
        }
        fonts.families.insert(FF::Name("semibold".into()), family);
    }
    ctx.set_fonts(fonts);
}

fn configure_style(ctx: &Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = Color32::from_rgb(0x1B, 0x1F, 0x29);
    visuals.extreme_bg_color = Color32::from_rgb(0x0D, 0x10, 0x17);
    visuals.faint_bg_color = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 10);
    visuals.override_text_color = Some(TEXT);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = SELECTION;
    visuals.selection.stroke = Stroke::new(1.0_f32, WHITE);
    visuals.window_stroke = Stroke::new(1.0_f32, white_a(40));
    visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, white_a(30));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 14);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 14);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, white_a(38));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 28);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 28);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, white_a(64));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, WHITE);
    visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 40);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 40);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, fade(ACCENT, 0.8));
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, WHITE);
    visuals.widgets.open.bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 24);
    visuals.widgets.open.weak_bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 24);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, white_a(64));
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(6.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.combo_width = 120.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;
    style.interaction.selectable_labels = true;
    ctx.set_style(style);
}

fn section_label(ui: &mut Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).font(font_semibold(9.5)).color(TEXT_TERTIARY));
    let rect = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), 1.0));
    ui.painter().line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0_f32, white_a(14)));
    ui.add_space(2.0);
}

fn switch_row(ui: &mut Ui, id: &str, label: &str, subtitle: &str, value: &mut bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
    let resp = ui
        .interact(rect, Id::new(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let changed = if resp.clicked() {
        *value = !*value;
        true
    } else {
        false
    };
    let p = ui.painter().clone();
    p.text(Pos2::new(rect.left() + 2.0, rect.top() + 9.0), Align2::LEFT_CENTER, label, font_prop(12.5), TEXT);
    let sub = truncate_to_width(&p, subtitle, font_prop(10.2), rect.width() - 70.0);
    p.text(Pos2::new(rect.left() + 2.0, rect.top() + 23.0), Align2::LEFT_CENTER, sub, font_prop(10.2), TEXT_TERTIARY);
    let track = Rect::from_center_size(Pos2::new(rect.right() - 20.0, rect.center().y), Vec2::new(36.0, 20.0));
    let fill = if *value {
        if resp.hovered() { ACCENT_HOVER } else { ACCENT }
    } else if resp.hovered() {
        Color32::from_rgb(0xAD, 0xBF, 0xD6)
    } else {
        Color32::from_rgb(0xC2, 0xD2, 0xE6)
    };
    p.rect_filled(track, 10, fill);
    let knob_x = if *value { track.right() - 10.0 } else { track.left() + 10.0 };
    p.circle_filled(Pos2::new(knob_x, track.center().y), 7.5, WHITE);
    changed
}

fn combo_row(ui: &mut Ui, label: &str, id: &str, value: &mut String, options: &[(&str, &str)]) {
    let current_label = options
        .iter()
        .find(|(v, _)| *v == value.as_str())
        .map(|(_, l)| (*l).to_string())
        .unwrap_or_else(|| value.clone());
    ui.horizontal(|ui| {
        ui.set_height(28.0);
        ui.label(RichText::new(label).font(font_prop(12.5)).color(TEXT_SECONDARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt(id)
                .width(168.0)
                .selected_text(RichText::new(current_label.clone()).size(11.8).color(TEXT))
                .show_ui(ui, |ui| {
                    ui.set_min_width(168.0);
                    for (val, lab) in options {
                        if ui.selectable_value(value, (*val).to_string(), *lab).clicked() {
                            ui.close_menu();
                        }
                    }
                });
        });
    });
}

fn soft_button(ui: &mut Ui, id: &str, label: &str, primary: bool, width: f32) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::hover());
    let resp = ui
        .interact(rect, Id::new(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter().clone();
    let (fill, text_color) = if primary {
        (if resp.hovered() { ACCENT_HOVER } else { ACCENT }, ACTION_TEXT)
    } else if resp.hovered() {
        (white_a(28), WHITE)
    } else {
        (white_a(16), TEXT)
    };
    p.rect_filled(rect, 9, fill);
    if !primary {
        p.rect_stroke(rect, 9, Stroke::new(1.0_f32, white_a(34)), StrokeKind::Inside);
    }
    p.text(rect.center(), Align2::CENTER_CENTER, label, font_semibold(11.5), text_color);
    // Center vertically within the horizontal layout row.
    resp.clicked()
}

