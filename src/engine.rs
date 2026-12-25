//! Local command understanding and real Windows task execution.
use crate::settings::pictures_dir;
use crate::win;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Open(String),
    Search { engine: String, query: String },
    TypeText(String),
    PressKeys(String),
    Click { button: String, count: u8, at: Option<(i32, i32)> },
    ClickNamed(String),
    TileWindows { app: String, count: usize },
    MoveTo(i32, i32),
    MoveRel(i32, i32),
    Scroll { dy: i32, dx: i32 },
    Volume(String),
    Screenshot,
    InspectScreen(String),
    ShowDesktop,
    Timer(String),
    Time,
    Note(String),
    ShowText(String),
    ClearNotes,
    Listen,
    Stop,
    Help,
    Unknown(String),
}

impl Action {
    /// Input and screen actions briefly hide SkyDesk so they reach the app beneath it.
    pub fn needs_desktop_focus(&self) -> bool {
        matches!(
            self,
            Action::TypeText(_)
                | Action::PressKeys(_)
                | Action::Click { .. }
                | Action::ClickNamed(_)
                | Action::MoveTo(_, _)
                | Action::MoveRel(_, _)
                | Action::Scroll { .. }
                | Action::Screenshot
                | Action::InspectScreen(_)
        )
    }

    pub fn is_direct(&self) -> bool {
        matches!(
            self,
            Action::Note(_) | Action::ShowText(_) | Action::ClearNotes | Action::Listen | Action::Stop | Action::Help | Action::Unknown(_)
        )
    }

    pub fn title(&self) -> String {
        match self {
            Action::Open(t) => format!("Open {}", short(t, 34)),
            Action::Search { engine, query } => format!("Search {} for “{}”", engine, short(query, 26)),
            Action::TypeText(t) => format!("Type “{}”", short(t, 30)),
            Action::PressKeys(k) => format!("Press {}", short(k, 30)),
            Action::Click { button, count, at } => {
                let mut s = if *count > 1 {
                    format!("{} click ×{}", title_case(button), count)
                } else {
                    format!("{} click", title_case(button))
                };
                if let Some((x, y)) = at {
                    s.push_str(&format!(" at {x},{y}"));
                }
                s
            }
            Action::ClickNamed(name) => format!("Click “{}”", short(name, 28)),
            Action::TileWindows { app, count } => format!("Create {count} {} windows", title_case(app)),
            Action::MoveTo(x, y) => format!("Move pointer to {x},{y}"),
            Action::MoveRel(dx, dy) => format!("Move pointer by {dx},{dy}"),
            Action::Scroll { dy, dx } => {
                if *dy != 0 {
                    format!("Scroll {}", if *dy > 0 { "up" } else { "down" })
                } else {
                    format!("Scroll {}", if *dx > 0 { "right" } else { "left" })
                }
            }
            Action::Volume(a) => format!("Volume {}", a),
            Action::Screenshot => "Take a screenshot".to_string(),
            Action::InspectScreen(_) => "Inspect the screen".to_string(),
            Action::ShowDesktop => "Show desktop".to_string(),
            Action::Timer(s) => format!("Timer: {}", short(s, 28)),
            Action::Time => "Tell the time".to_string(),
            Action::Note(n) => format!("Save note “{}”", short(n, 28)),
            Action::ShowText(s) => format!("Show “{}”", short(s, 28)),
            Action::ClearNotes => "Clear task notes".to_string(),
            Action::Listen => "Start listening".to_string(),
            Action::Stop => "Stop".to_string(),
            Action::Help => "Show local commands".to_string(),
            Action::Unknown(s) => format!("Understand “{}”", short(s, 28)),
        }
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn short(s: &str, max: usize) -> String {
    let clean: String = s.chars().map(|c| if c == '\n' { ' ' } else { c }).collect();
    if clean.chars().count() <= max {
        clean
    } else {
        let cut: String = clean.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// Strip leading wake words / politeness and surrounding punctuation.
fn strip_lead(mut orig: &str, mut low: &str) -> (String, String) {
    let prefixes = [
        "hey skydive",
        "hey skydesk",
        "skydive",
        "skydesk",
        "assistant",
        "please",
        "can you",
        "could you",
        "would you",
        "will you",
        "kindly",
        "i want you to",
        "i'd like you to",
        "go ahead and",
    ];
    loop {
        let mut changed = false;
        for p in prefixes {
            if low == p {
                orig = "";
                low = "";
                changed = true;
                break;
            }
            if let Some(after) = low.strip_prefix(p) {
                if after.starts_with(|c: char| c.is_whitespace() || c == ',' || c == ':') {
                    let consumed = low.len() - after.len();
                    orig = &orig[consumed..];
                    low = after;
                    orig = orig.trim_start_matches(|c: char| c.is_whitespace() || c == ',' || c == ':');
                    low = low.trim_start_matches(|c: char| c.is_whitespace() || c == ',' || c == ':');
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    (
        orig.trim().trim_end_matches(|c: char| c == '.' || c == '!' || c == '?' || c == ',').to_string(),
        low.trim().trim_end_matches(|c: char| c == '.' || c == '!' || c == '?' || c == ',').to_string(),
    )
}

fn strip_prefix_keep<'a>(orig: &'a str, low: &'a str, prefix: &str) -> Option<&'a str> {
    let after = low.strip_prefix(prefix)?;
    if after.is_empty() || after.starts_with(char::is_whitespace) {
        let consumed = low.len() - after.len();
        Some(orig[consumed..].trim())
    } else {
        None
    }
}

pub fn parse(raw: &str) -> Action {
    let clean = raw.trim().trim_matches(|c: char| c == '"' || c == '“' || c == '”');
    if clean.is_empty() {
        return Action::Help;
    }
    let low0 = clean.to_lowercase();
    let (orig_s, low_s) = strip_lead(clean, &low0);
    let orig = orig_s.trim_matches(|c: char| c == '"' || c == '“' || c == '”');
    let low = low_s.as_str();

    if low.is_empty() {
        return Action::Help;
    }

    // Stop / cancel.
    if matches!(
        low,
        "stop" | "cancel" | "abort" | "never mind" | "nevermind" | "stop listening" | "stop it" | "quiet" | "be quiet"
    ) {
        return Action::Stop;
    }

    // Help.
    if matches!(low, "help" | "commands" | "what can you do" | "what can i say" | "show commands" | "how does this work") {
        return Action::Help;
    }

    // Start listening by voice.
    if matches!(low, "listen" | "start listening" | "listen to me" | "voice on" | "start voice" | "wake up") {
        return Action::Listen;
    }

    // Screenshot.
    if low == "screenshot"
        || low.starts_with("take a screenshot")
        || low.starts_with("take screenshot")
        || low.starts_with("capture the screen")
        || low.starts_with("capture screen")
        || low.starts_with("grab a screenshot")
        || low.starts_with("screenshot the screen")
    {
        return Action::Screenshot;
    }

    // Time.
    if matches!(low, "time" | "what time is it" | "what's the time" | "what is the time" | "current time" | "tell me the time")
        || low.starts_with("what time")
    {
        return Action::Time;
    }

    // Notes.
    if matches!(low, "clear notes" | "clear my notes" | "clear the notes" | "clear task notes" | "forget my notes") {
        return Action::ClearNotes;
    }
    for p in [
        "note that ",
        "note down ",
        "note ",
        "remember that ",
        "remember ",
        "make a note ",
        "make a note that ",
        "add a note ",
        "add a note that ",
        "write down ",
    ] {
        if let Some(rest) = low.strip_prefix(p) {
            let consumed = low.len() - rest.len();
            let body = orig[consumed..].trim();
            if !body.is_empty() {
                return Action::Note(body.to_string());
            }
        }
    }

    for p in [
        "look at my screen and ",
        "look at my screen ",
        "look at the screen and ",
        "look at the screen ",
        "what is on my screen",
        "what's on my screen",
        "read my screen",
        "describe my screen",
        "check my screen",
        "see my screen",
        "screen vision",
    ] {
        if low == p.trim() || low.starts_with(p) {
            return Action::InspectScreen(orig.to_string());
        }
    }

    for p in [
        "show on screen ",
        "display on screen ",
        "show message ",
        "tell them ",
        "caption ",
        "display ",
        "show ",
    ] {
        if let Some(rest) = low.strip_prefix(p) {
            let consumed = low.len() - rest.len();
            let body = orig[consumed..].trim();
            if !body.is_empty() && body != "help" && body != "notes" && body != "commands" {
                return Action::ShowText(body.to_string());
            }
        }
    }

    // Tile multiple windows ("create four chrome windows", "open 4 notepad windows", "tile 2 edge windows").
    for p in ["create ", "open ", "tile ", "arrange "] {
        if let Some(rest) = low.strip_prefix(p) {
            let words: Vec<&str> = rest.split_whitespace().collect();
            if words.len() >= 3 && (words.last() == Some(&"windows") || words.last() == Some(&"window")) {
                let count = match words[0] {
                    "one" | "1" => Some(1),
                    "two" | "2" => Some(2),
                    "three" | "3" => Some(3),
                    "four" | "4" => Some(4),
                    "six" | "6" => Some(6),
                    _ => words[0].parse::<usize>().ok().filter(|n| (1..=6).contains(n)),
                };
                if let Some(n) = count {
                    let app = words[1..words.len() - 1].join(" ");
                    if !app.is_empty() {
                        return Action::TileWindows { app, count: n };
                    }
                }
            }
        }
    }

    // Named UI control click ("click Save", "click OK", "click Send").
    // Skip complex natural-language sentences so they route to the AI brain instead.
    if let Some(rest) = low.strip_prefix("click ") {
        let rest_trim = rest.trim().trim_end_matches('.');
        let words: Vec<&str> = rest_trim.split_whitespace().collect();
        let is_coord = rest_trim.starts_with("at ") || rest_trim.contains(',');
        let is_plain_btn = matches!(rest_trim, "here" | "now" | "left" | "right" | "middle" | "twice");
        let is_sentence = words.len() > 3
            || words.iter().any(|w| matches!(*w, "within" | "inside" | "under" | "from" | "then" | "that" | "which" | "where"));
        if !rest_trim.is_empty() && !is_coord && !is_plain_btn && !is_sentence {
            let consumed = low.len() - rest.len();
            let orig_label = orig[consumed..]
                .trim()
                .trim_end_matches('.')
                .trim_matches('"')
                .trim_matches('\'');
            let orig_label = orig_label
                .strip_prefix("on ")
                .or_else(|| orig_label.strip_prefix("the "))
                .unwrap_or(orig_label)
                .trim();
            if !orig_label.is_empty() {
                return Action::ClickNamed(orig_label.to_string());
            }
        }
    }

    // Common app commands expressed as shortcuts.
    let shortcut = match low {
        "copy" | "copy that" | "copy selection" => Some("ctrl+c"),
        "paste" | "paste that" => Some("ctrl+v"),
        "cut" => Some("ctrl+x"),
        "undo" => Some("ctrl+z"),
        "redo" => Some("ctrl+y"),
        "select all" => Some("ctrl+a"),
        "save" | "save file" => Some("ctrl+s"),
        "save as" => Some("ctrl+shift+s"),
        "print" => Some("ctrl+p"),
        "close tab" => Some("ctrl+w"),
        "new tab" => Some("ctrl+t"),
        "reopen tab" | "reopen closed tab" => Some("ctrl+shift+t"),
        "refresh" | "reload" => Some("f5"),
        "snap left" | "window left" => Some("win+left"),
        "snap right" | "window right" => Some("win+right"),
        "maximize" | "maximize window" => Some("win+up"),
        "minimize" | "minimize window" => Some("win+down"),
        "lock" | "lock laptop" => Some("win+l"),
        "switch window" | "next window" => Some("alt+tab"),
        "play" | "pause" | "play pause" | "resume music" => Some("media_play_pause"),
        "next track" | "next song" | "skip song" => Some("media_next"),
        "previous track" | "previous song" | "last song" => Some("media_prev"),
        "lock computer" | "lock the computer" | "lock screen" | "lock the screen" => Some("win+l"),
        "open run dialog" | "run dialog" => Some("win+r"),
        "task manager" | "open task manager" => Some("ctrl+shift+esc"),
        "file explorer shortcut" => Some("win+e"),
        "page down" => Some("pagedown"),
        "page up" => Some("pageup"),
        _ => None,
    };
    if let Some(keys) = shortcut {
        return Action::PressKeys(keys.to_string());
    }
    if matches!(low, "show desktop" | "minimize all" | "minimize all windows") {
        return Action::ShowDesktop;
    }
    if low.contains("timer") || low.contains("countdown") {
        return Action::Timer(raw.trim().to_string());
    }

    // Click.
    if low == "click" || low.starts_with("click ") || low.starts_with("double click") || low.starts_with("double-click")
        || low.starts_with("right click") || low.starts_with("right-click") || low.starts_with("rightclick")
        || low.starts_with("middle click") || low.starts_with("middle-click")
    {
        let (button, mut count, mut tail) = if let Some(t) = low.strip_prefix("double click") {
            ("left".to_string(), 2u8, t.to_string())
        } else if let Some(t) = low.strip_prefix("double-click") {
            ("left".to_string(), 2u8, t.to_string())
        } else if let Some(t) = low.strip_prefix("right click") {
            ("right".to_string(), 1u8, t.to_string())
        } else if let Some(t) = low.strip_prefix("right-click") {
            ("right".to_string(), 1u8, t.to_string())
        } else if let Some(t) = low.strip_prefix("rightclick") {
            ("right".to_string(), 1u8, t.to_string())
        } else if let Some(t) = low.strip_prefix("middle click") {
            ("middle".to_string(), 1u8, t.to_string())
        } else if let Some(t) = low.strip_prefix("middle-click") {
            ("middle".to_string(), 1u8, t.to_string())
        } else {
            ("left".to_string(), 1u8, low.strip_prefix("click").unwrap_or("").to_string())
        };
        tail = tail.trim().trim_start_matches("at ").trim().to_string();
        if count == 1 && (tail.contains("double") || tail.contains("twice")) {
            count = 2;
            tail = tail.replace("double", "").replace("twice", "");
        }
        if count == 1 && tail.contains("right") {
            // "click right" means right click.
            let at = parse_coords(&tail);
            if at.is_none() {
                return Action::Click { button: "right".to_string(), count: 1, at: None };
            }
        }
        let at = parse_coords(&tail);
        let is_plain_tail = matches!(tail.trim(), "" | "here" | "now" | "left" | "right" | "middle" | "twice" | "double");
        if !tail.is_empty() && at.is_none() && !is_plain_tail {
            return Action::Unknown(raw.trim().to_string());
        }
        return Action::Click { button, count, at };
    }

    // Mouse movement.
    if low.starts_with("move mouse")
        || low.starts_with("move the mouse")
        || low.starts_with("move the cursor")
        || low.starts_with("move cursor")
        || low.starts_with("move pointer")
    {
        let tail = low
            .trim_start_matches("move the mouse")
            .trim_start_matches("move mouse")
            .trim_start_matches("move the cursor")
            .trim_start_matches("move cursor")
            .trim_start_matches("move pointer")
            .trim();
        if let Some((x, y)) = parse_coords(tail) {
            return Action::MoveTo(x, y);
        }
        let dirs = ["left", "right", "up", "down"];
        for d in dirs {
            if tail.starts_with(d) {
                let num = first_int(&tail[d.len()..]).unwrap_or(120).clamp(1, 4000);
                return match d {
                    "left" => Action::MoveRel(-num, 0),
                    "right" => Action::MoveRel(num, 0),
                    "up" => Action::MoveRel(0, -num),
                    _ => Action::MoveRel(0, num),
                };
            }
        }
        return Action::Unknown(raw.trim().to_string());
    }

    // Scrolling.
    if low == "scroll" || low.starts_with("scroll ") {
        let tail = low.strip_prefix("scroll").unwrap_or("").trim();
        let (dir, count_src) = if let Some(r) = tail.strip_prefix("down") {
            ("down", r)
        } else if let Some(r) = tail.strip_prefix("up") {
            ("up", r)
        } else if let Some(r) = tail.strip_prefix("left") {
            ("left", r)
        } else if let Some(r) = tail.strip_prefix("right") {
            ("right", r)
        } else {
            ("down", tail)
        };
        let n = first_int(count_src).unwrap_or(3).clamp(1, 60);
        return match dir {
            "up" => Action::Scroll { dy: n, dx: 0 },
            "down" => Action::Scroll { dy: -n, dx: 0 },
            "left" => Action::Scroll { dy: 0, dx: -n },
            _ => Action::Scroll { dy: 0, dx: n },
        };
    }

    // Volume.
    if low == "mute" || low == "unmute" || low == "volume mute" || low == "mute volume" || low == "silence" {
        return Action::Volume("mute".to_string());
    }
    if low.contains("volume") || low.starts_with("turn it up") || low.starts_with("turn it down") || low.starts_with("louder") || low.starts_with("quieter") {
        if low.contains("up") || low.contains("increase") || low.contains("raise") || low.contains("louder") {
            return Action::Volume("up".to_string());
        }
        if low.contains("down") || low.contains("decrease") || low.contains("lower") || low.contains("quieter") {
            return Action::Volume("down".to_string());
        }
        if low.contains("mute") || low.contains("silence") {
            return Action::Volume("mute".to_string());
        }
    }

    // Search (must precede "open" only when the verb is search).
    for p in ["search youtube for ", "search for ", "search the web for ", "search ", "google ", "look up ", "look for "] {
        if let Some(rest) = strip_prefix_keep(orig, low, p.trim_end()) {
            let q = rest.trim();
            if !q.is_empty() && !low.starts_with("look for") {
                let engine = if low.starts_with("search youtube") { "YouTube" } else { "Google" };
                return Action::Search { engine: engine.to_string(), query: q.to_string() };
            }
        }
    }
    if let Some(rest) = strip_prefix_keep(orig, low, "youtube") {
        if !rest.is_empty() {
            return Action::Search { engine: "YouTube".to_string(), query: rest.to_string() };
        }
    }
    if let Some(rest) = strip_prefix_keep(orig, low, "play") {
        if let Some(q) = rest.strip_suffix(" on youtube").or_else(|| rest.strip_suffix(" on you tube")) {
            return Action::Search { engine: "YouTube".to_string(), query: q.trim().to_string() };
        }
    }

    // Open / launch / go to.
    for p in ["open", "launch", "start", "go to", "visit", "navigate to"] {
        if let Some(rest) = strip_prefix_keep(orig, low, p) {
            let target = rest.trim();
            // "open youtube lofi" -> search YouTube.
            let lower_target = target.to_lowercase();
            for site in ["youtube", "google", "bing", "amazon"] {
                if let Some(after) = lower_target.strip_prefix(site) {
                    if after.starts_with(char::is_whitespace) {
                        let q = target[site.len()..].trim();
                        if !q.is_empty() {
                            let engine = match site {
                                "youtube" => "YouTube",
                                "bing" => "Bing",
                                "amazon" => "Amazon",
                                _ => "Google",
                            };
                            return Action::Search { engine: engine.to_string(), query: q.to_string() };
                        }
                    }
                }
            }
            if target.is_empty() {
                return Action::Unknown(raw.trim().to_string());
            }
            return Action::Open(target.to_string());
        }
    }

    // Type / write.
    for p in ["type out", "type this", "type", "write"] {
        if let Some(rest) = strip_prefix_keep(orig, low, p) {
            let body = rest.trim();
            if !body.is_empty() {
                return Action::TypeText(body.to_string());
            }
        }
    }

    // Press keys.
    for p in ["press the keys", "press keys", "press key", "press", "hit", "tap", "key"] {
        if let Some(rest) = strip_prefix_keep(orig, low, p) {
            let spec = rest
                .trim()
                .trim_start_matches("the ")
                .trim_start_matches("keys ")
                .trim_start_matches("key ")
                .trim();
            if !spec.is_empty() {
                return Action::PressKeys(spec.to_string());
            }
        }
    }

    Action::Unknown(raw.trim().to_string())
}

fn first_int(s: &str) -> Option<i32> {
    let mut digits = String::new();
    let mut started = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            started = true;
        } else if started {
            break;
        }
    }
    digits.parse::<i32>().ok()
}

fn parse_coords(s: &str) -> Option<(i32, i32)> {
    let mut nums = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut negative_allowed = true;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_digit() || (c == '-' && negative_allowed && i + 1 < bytes.len() && (bytes[i + 1] as char).is_ascii_digit()) {
            let start = i;
            if c == '-' {
                i += 1;
            }
            while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                i += 1;
            }
            if let Ok(n) = s[start..i].parse::<i32>() {
                nums.push(n);
            }
            negative_allowed = false;
        } else {
            if !c.is_whitespace() && c != ',' && c != 'x' && c != 'X' && c != '&' {
                negative_allowed = true;
            }
            i += 1;
        }
    }
    if nums.len() >= 2 {
        Some((nums[0], nums[1]))
    } else {
        None
    }
}

pub fn help_text() -> &'static str {
    "Local commands: open notepad · open youtube · search for golden retrievers · type hello world · press ctrl+l · click at 500,300 · double click · scroll down 4 · move mouse to 300,200 · volume up · mute · take a screenshot · note buy milk · clear notes · what time is it · listen · stop"
}

fn known_site(word: &str) -> Option<&'static str> {
    match word {
        "youtube" | "you tube" => Some("https://www.youtube.com"),
        "google" => Some("https://www.google.com"),
        "gmail" => Some("https://mail.google.com"),
        "github" => Some("https://github.com"),
        "chatgpt" => Some("https://chatgpt.com"),
        "wikipedia" => Some("https://www.wikipedia.org"),
        "reddit" => Some("https://www.reddit.com"),
        "twitter" | "x" => Some("https://x.com"),
        "outlook" => Some("https://outlook.live.com"),
        "maps" | "google maps" => Some("https://maps.google.com"),
        "drive" | "google drive" => Some("https://drive.google.com"),
        "docs" | "google docs" => Some("https://docs.google.com"),
        "netflix" => Some("https://www.netflix.com"),
        "amazon" => Some("https://www.amazon.com"),
        "linkedin" => Some("https://www.linkedin.com"),
        "weather" => Some("https://weather.com"),
        "bing" => Some("https://www.bing.com"),
        "spotify" => Some("https://open.spotify.com"),
        _ => None,
    }
}

fn known_app(word: &str) -> Option<&'static str> {
    match word {
        "notepad" | "note pad" | "text editor" => Some("notepad.exe"),
        "calculator" | "calc" => Some("calc.exe"),
        "paint" | "ms paint" => Some("mspaint.exe"),
        "explorer" | "file explorer" | "files" => Some("explorer.exe"),
        "cmd" | "command prompt" | "terminal" => Some("cmd.exe"),
        "settings" | "windows settings" => Some("ms-settings:"),
        "task manager" => Some("taskmgr.exe"),
        "control panel" => Some("control.exe"),
        "registry editor" | "registry" => Some("regedit.exe"),
        "snipping tool" => Some("snippingtool.exe"),
        "clock" | "alarms" => Some("ms-clock:"),
        "calendar" => Some("outlookcal:"),
        "mail" => Some("outlookmail:"),
        "camera" => Some("microsoft.windows.camera:"),
        "photos" => Some("ms-photos:"),
        "store" | "microsoft store" => Some("ms-windows-store:"),
        "edge" | "microsoft edge" => Some("msedge.exe"),
        "chrome" | "google chrome" => Some("chrome.exe"),
        "firefox" => Some("firefox.exe"),
        "word" | "microsoft word" => Some("winword.exe"),
        "excel" | "microsoft excel" => Some("excel.exe"),
        "powerpoint" | "microsoft powerpoint" => Some("powerpnt.exe"),
        "spotify" => Some("spotify.exe"),
        "vs code" | "visual studio code" | "code" => Some("code.cmd"),
        _ => None,
    }
}

/// Splits chained commands like "open notepad and type hello" into sequential
/// actions when every segment parses into a known local action.
pub fn parse_chain(raw: &str) -> Vec<Action> {
    let single = parse(raw);
    if !matches!(single, Action::Unknown(_)) {
        // Avoid splitting "type foo and bar" or "note foo and bar".
        if matches!(single, Action::TypeText(_) | Action::Note(_) | Action::ShowText(_) | Action::Search { .. }) {
            return vec![single];
        }
    }
    for sep in [" and then ", ", then ", " then ", " and "] {
        if let Some((a, b)) = raw.split_once(sep) {
            let a = a.trim();
            let b = b.trim();
            if !a.is_empty() && !b.is_empty() {
                let act_a = parse(a);
                let act_b = parse(b);
                if !matches!(act_a, Action::Unknown(_)) && !matches!(act_b, Action::Unknown(_)) {
                    let mut out = vec![act_a];
                    out.extend(parse_chain(b));
                    return out;
                }
            }
        }
    }
    vec![single]
}

/// Plays a subtle, non-blocking native Windows audio chime ("start" | "done" | "stop").
/// Zero PowerShell spawn, zero external or proprietary audio files.
pub fn play_cue(kind: &str) {
    win::play_chime(kind);
}

fn resolve_open_target(target: &str) -> Result<(String, String), String> {
    let t = target
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '“' || c == '”');
    if t.is_empty() {
        return Err("Tell me what to open, for example: open notepad.".to_string());
    }
    let low_dir = t.to_lowercase();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = std::path::PathBuf::from(profile);
        let folder = match low_dir.as_str() {
            "downloads" | "my downloads" => Some(p.join("Downloads")),
            "documents" | "my documents" => Some(p.join("Documents")),
            "desktop" | "my desktop" => Some(p.join("Desktop")),
            "pictures" | "my pictures" => Some(p.join("Pictures")),
            "videos" | "my videos" => Some(p.join("Videos")),
            "music" | "my music" => Some(p.join("Music")),
            _ => None,
        };
        if let Some(f) = folder {
            return Ok((f.to_string_lossy().to_string(), format!("Opened {}.", title_case(&low_dir))));
        }
    }
    let lower = t.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ms-") || lower.starts_with("microsoft.windows.") {
        return Ok((t.to_string(), format!("Opened {t}.")));
    }
    if let Some(site) = known_site(&lower) {
        return Ok((site.to_string(), format!("Opened {}.", title_case(&lower))));
    }
    if let Some(app) = known_app(&lower) {
        return Ok((app.to_string(), format!("Opened {}.", title_case(&lower))));
    }
    // Looks like a domain (example.com) without spaces.
    if !lower.contains(char::is_whitespace) && lower.contains('.') && !lower.contains('\\') && !lower.contains('/') {
        let url = format!("https://{t}");
        return Ok((url, format!("Opened {t}.")));
    }
    // A file or folder path, or an executable on PATH; let Windows Shell resolve it.
    Ok((t.to_string(), format!("Asked Windows to open “{t}”.")))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else if c == ' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn create_no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn launch_with_shell(target: &str) -> Result<(), String> {
    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/C", "start", "", target]);
    create_no_window(&mut cmd);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Windows could not start “{target}”: {e}"))
}

pub fn run_powershell(script: &str) -> Result<String, String> {
    let wrapped = format!(
        "$ErrorActionPreference='Stop'; try {{ [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 }} catch {{}}; {script}"
    );
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &wrapped,
    ]);
    create_no_window(&mut cmd);
    let output = cmd
        .output()
        .map_err(|e| format!("PowerShell could not start: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let out = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !err.is_empty() { err } else if !out.is_empty() { out } else { format!("exit code {:?}", output.status.code()) };
        return Err(msg);
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn millis_now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn capture_dir() -> PathBuf {
    pictures_dir().join("SkyDesk")
}

/// Captures the primary screen to a real PNG natively via GDI BitBlt (~30–60 ms).
pub fn take_screenshot() -> Result<(PathBuf, u64), String> {
    let dir = capture_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let path = dir.join(format!("capture-{}.png", millis_now()));
    let size = win::capture_screen_png(&path)?;
    verify_png(&path)?;
    Ok((path, size))
}

pub fn verify_png(path: &PathBuf) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("The screenshot file was not written: {e}"))?;
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("The screenshot file is not a valid PNG.".to_string());
    }
    Ok(())
}

fn now_string() -> Result<String, String> {
    let s = run_powershell("(Get-Date).ToString('dddd, MMMM d, yyyy h:mm tt')")?;
    if s.is_empty() {
        Err("The clock returned an empty answer.".to_string())
    } else {
        Ok(s)
    }
}

/// Target pointer speed in desktop points/sec for the cursor presets.
/// Recovered from `DesktopControl.CursorSpeed` table at `0x140b1dc90`:
/// raw 0 = deliberate = 2600.0, raw 1 = balanced = 5200.0, raw 2 = fast = 0.0 (moves immediately).
/// Absent/unknown values fall back to balanced in the rebuild (the original reads an absent
/// `skydive.cursorSpeed` key as nil, so its UI/server fallback is not statically known).
pub fn cursor_speed_px_per_sec(setting: &str) -> f64 {
    match setting {
        "deliberate" => 2600.0,
        "fast" => 0.0,
        _ => 5200.0,
    }
}

pub fn uia_snapshot(max_elements: usize) -> Result<String, String> {
    crate::uia_worker::snapshot(max_elements)
}

pub fn uia_invoke(handle: i64, target_id: i64) -> Result<String, String> {
    crate::uia_worker::invoke(handle, target_id)
}

/// Performs one action with real cancellation checks before and during input operations.
pub fn execute_cancellable(
    action: &Action,
    cursor_speed: &str,
    cancel: Option<&AtomicBool>,
    log: &mut dyn FnMut(String),
) -> Result<String, String> {
    let is_stopped = || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) || crate::security::is_killed();
    if is_stopped() {
        return Err("Cancelled by user / emergency stop.".to_string());
    }
    if let Action::TypeText(text) = action {
        let fallback = AtomicBool::new(false);
        let tok = cancel.unwrap_or(&fallback);
        log("Typing into the active window".to_string());
        win::type_text_cancellable(text, tok)?;
        return Ok(format!(
            "Typed {} character{}.",
            text.chars().count(),
            if text.chars().count() == 1 { "" } else { "s" }
        ));
    }
    if let Action::TileWindows { app, count } = action {
        let n = (*count).clamp(1, 6);
        log(format!("Creating and tiling {n} {app} window(s)"));
        let resolved = known_app(&app.to_lowercase()).unwrap_or(app.as_str()).to_string();
        for _ in 0..n {
            if is_stopped() {
                return Err("Cancelled while opening windows.".to_string());
            }
            let mut cmd = Command::new("cmd.exe");
            cmd.args(["/C", "start", "", &resolved]);
            if resolved.to_lowercase().contains("chrome") || resolved.to_lowercase().contains("msedge") {
                cmd.arg("--new-window");
            }
            create_no_window(&mut cmd);
            let _ = cmd.spawn();
            thread::sleep(Duration::from_millis(180));
        }
        if is_stopped() {
            return Err("Cancelled before tiling windows.".to_string());
        }
        thread::sleep(Duration::from_millis(750));
        if is_stopped() {
            return Err("Cancelled before tiling windows.".to_string());
        }
        let tiled = win::tile_windows_matching(app, n)?;
        return Ok(format!("Tiled {tiled} {app} window(s) on screen."));
    }
    let res = execute(action, cursor_speed, log)?;
    if is_stopped() {
        return Err("Cancelled after step finished; stopping remaining actions.".to_string());
    }
    Ok(res)
}

/// Performs one action. `log` receives progress lines; the return value is the result line.
pub fn execute(action: &Action, cursor_speed: &str, log: &mut dyn FnMut(String)) -> Result<String, String> {
    let speed_px = cursor_speed_px_per_sec(cursor_speed);
    match action {
        Action::Open(target) => {
            let trimmed = target.trim();
            let is_url = trimmed.to_lowercase().starts_with("http://")
                || trimmed.to_lowercase().starts_with("https://")
                || trimmed.to_lowercase().starts_with("ms-")
                || trimmed.contains('.');
            // When opening a desktop application that is ALREADY running, preserve its exact
            // window state (Maximized stays Maximized, Restored stays Restored, Minimized stays Minimized)!
            if !is_url {
                if let Some((title, state, fg_ok)) = crate::win::activate_existing_app_preserving_state(trimmed) {
                    let note = match state {
                        crate::win::WindowState::Minimized => {
                            format!("“{title}” is already running (minimized — state preserved; say 'restore {trimmed}' if you want it un-minimized).")
                        }
                        _ if fg_ok => {
                            format!("“{title}” is already running ({} — state preserved and focused).", state.as_str())
                        }
                        _ => {
                            format!("“{title}” is already running ({} — state preserved; Windows kept current focus).", state.as_str())
                        }
                    };
                    log(note.clone());
                    return Ok(note);
                }
            }
            let (resolved, message) = resolve_open_target(target)?;
            log(format!("Launching {resolved}"));
            launch_with_shell(&resolved)?;
            Ok(message)
        }
        Action::Search { engine, query } => {
            let url = match engine.as_str() {
                "YouTube" => format!("https://www.youtube.com/results?search_query={}", percent_encode(query)),
                "Bing" => format!("https://www.bing.com/search?q={}", percent_encode(query)),
                "Amazon" => format!("https://www.amazon.com/s?k={}", percent_encode(query)),
                _ => format!("https://www.google.com/search?q={}", percent_encode(query)),
            };
            log(format!("Opening {engine} results"));
            launch_with_shell(&url)?;
            Ok(format!("Searched {engine} for “{query}”."))
        }
        Action::TypeText(text) => {
            log("Typing into the active window".to_string());
            win::type_text(text)?;
            Ok(format!("Typed {} character{}.", text.chars().count(), if text.chars().count() == 1 { "" } else { "s" }))
        }
        Action::PressKeys(spec) => {
            log(format!("Sending keys: {spec}"));
            win::press_keys(spec)
        }
        Action::ShowDesktop => {
            log("Showing desktop while preserving SkyDesk".to_string());
            win::show_desktop_preserving_skydesk().map(|(msg, _)| msg)
        }
        Action::Timer(raw) => {
            let low = raw.to_lowercase();
            if low.contains("cancel") || low.contains("stop") {
                let rec = crate::timer::cancel_timer(None)?;
                Ok(format!("Cancelled timer “{}”.", rec.label))
            } else if low.contains("pause") {
                let rec = crate::timer::pause_timer(None)?;
                Ok(format!("Paused timer “{}” with {} remaining.", rec.label, crate::timer::format_duration(rec.remaining_secs)))
            } else if low.contains("resume") {
                let rec = crate::timer::resume_timer(None)?;
                Ok(format!("Resumed timer “{}” ({} remaining).", rec.label, crate::timer::format_duration(rec.remaining_secs)))
            } else if low.contains("how much") || low.contains("remaining") || low.contains("status") || low.contains("left") {
                Ok(crate::timer::status_summary())
            } else if let Some(secs) = crate::timer::parse_duration_secs(&raw) {
                let rec = crate::timer::start_timer(secs, None)?;
                Ok(format!("Started timer for {} (id #{} — verified running).", crate::timer::format_duration(rec.total_secs), rec.id))
            } else {
                Err("How long should I set the timer for? (e.g. 'set a timer for 5 minutes' or '30 seconds'.)".to_string())
            }
        }
        Action::Click { button, count, at } => {
            if let Some((x, y)) = at {
                log(format!("Moving virtual cursor to {x},{y}"));
                win::click_with_virtual_cursor(*x, *y, button, *count, speed_px, true)
            } else {
                log("Sending mouse click".to_string());
                win::click(button, *count)
            }
        }
        Action::ClickNamed(label) => {
            log(format!("Looking for “{label}”"));
            match win::find_control_by_name(label) {
                Some((x, y, matched)) => {
                    log(format!("Clicking “{matched}” at {x},{y}"));
                    win::click_with_virtual_cursor(x, y, "left", 1, speed_px, true)
                }
                None => {
                    // Tier 1 fallback: query live Windows UI Automation tree via uia_bridge.py.
                    log(format!("Win32 control not found; trying UI Automation for “{label}”"));
                    match uia_snapshot(40) {
                        Ok(raw) => {
                            let parsed = serde_json::from_str::<serde_json::Value>(&raw).ok();
                            let needle = label.trim().to_lowercase();
                            let found = parsed.as_ref().and_then(|v| {
                                let handle = v.get("handle").and_then(|h| h.as_i64())?;
                                let elems = v.get("elements").and_then(|e| e.as_array())?;
                                // Prefer exact match, then case-insensitive substring match.
                                let pick = elems
                                    .iter()
                                    .find(|el| {
                                        el.get("name")
                                            .and_then(|n| n.as_str())
                                            .is_some_and(|n| n.trim().to_lowercase() == needle)
                                    })
                                    .or_else(|| {
                                        elems.iter().find(|el| {
                                            el.get("name")
                                                .and_then(|n| n.as_str())
                                                .is_some_and(|n| n.to_lowercase().contains(&needle))
                                        })
                                    })?;
                                let id = pick.get("id").and_then(|i| i.as_i64())?;
                                let name = pick.get("name").and_then(|n| n.as_str()).unwrap_or(label).to_string();
                                Some((handle, id, name))
                            });
                            if let Some((handle, target_id, matched)) = found {
                                log(format!("Invoking UIA element #{target_id} “{matched}”"));
                                uia_invoke(handle, target_id)
                                    .map(|_| format!("Clicked “{matched}” via UI Automation."))
                            } else {
                                Err(format!(
                                    "Could not find “{label}” via Win32 or UI Automation in the active window. Try `click at X,Y` or screen vision (`look at my screen`)."
                                ))
                            }
                        }
                        Err(e) => Err(format!(
                            "Could not find “{label}” in the active window (UIA unavailable: {e}). Try `click at X,Y` or `look at my screen`."
                        )),
                    }
                }
            }
        }
        Action::TileWindows { app, count } => {
            let n = (*count).clamp(1, 6);
            log(format!("Creating and tiling {n} {app} window(s)"));
            let resolved = known_app(&app.to_lowercase()).unwrap_or(app.as_str()).to_string();
            for _ in 0..n {
                let mut cmd = Command::new("cmd.exe");
                cmd.args(["/C", "start", "", &resolved]);
                if resolved.to_lowercase().contains("chrome") || resolved.to_lowercase().contains("msedge") {
                    cmd.arg("--new-window");
                }
                create_no_window(&mut cmd);
                let _ = cmd.spawn();
                thread::sleep(Duration::from_millis(180));
            }
            thread::sleep(Duration::from_millis(750));
            let tiled = win::tile_windows_matching(app, n)?;
            Ok(format!("Tiled {tiled} {app} window(s) on screen."))
        }
        Action::MoveTo(x, y) => {
            crate::cursor_overlay::send(crate::cursor_overlay::CursorCmd::MoveTo {
                x: *x,
                y: *y,
                px_per_sec: speed_px,
            });
            win::mouse_move_smooth(*x, *y, speed_px)?;
            Ok(format!("Moved the pointer to {x},{y} ({cursor_speed} speed)."))
        }
        Action::MoveRel(dx, dy) => {
            win::mouse_move_rel_smooth(*dx, *dy, speed_px)?;
            Ok(format!("Moved the pointer by {dx},{dy} pixels ({cursor_speed} speed)."))
        }
        Action::Scroll { dy, dx } => {
            log("Sending scroll wheel input".to_string());
            win::scroll(*dy, *dx)
        }
        Action::Volume(which) => win::volume(which),
        Action::Screenshot => {
            log("Capturing the primary screen to a PNG".to_string());
            let (path, size) = take_screenshot()?;
            Ok(format!(
                "Screenshot saved to {} ({} KB, PNG verified).",
                path.display(),
                (size / 1024).max(1)
            ))
        }
        Action::Time => {
            let s = now_string()?;
            Ok(format!("It is {s}."))
        }
        Action::Help => Ok(help_text().to_string()),
        Action::Unknown(_) => Ok(format!(
            "I couldn't map that to a local action yet. Try one of these: {}",
            help_text()
        )),
        Action::Note(_) | Action::ShowText(_) | Action::InspectScreen(_) | Action::ClearNotes | Action::Listen | Action::Stop => {
            Ok("Handled by SkyDesk.".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_commands() {
        assert_eq!(parse("open notepad"), Action::Open("notepad".into()));
        assert_eq!(parse("Open YouTube"), Action::Open("YouTube".into()));
        assert_eq!(parse("search for cute cats"), Action::Search { engine: "Google".into(), query: "cute cats".into() });
        assert_eq!(parse("type hello world"), Action::TypeText("hello world".into()));
        assert_eq!(parse("press ctrl+l"), Action::PressKeys("ctrl+l".into()));
        assert_eq!(parse("click at 500,300"), Action::Click { button: "left".into(), count: 1, at: Some((500, 300)) });
        assert_eq!(parse("double click"), Action::Click { button: "left".into(), count: 2, at: None });
        assert_eq!(parse("scroll down 4"), Action::Scroll { dy: -4, dx: 0 });
        assert_eq!(parse("volume up"), Action::Volume("up".into()));
        assert_eq!(parse("take a screenshot"), Action::Screenshot);
        assert_eq!(parse("note buy milk"), Action::Note("buy milk".into()));
        assert_eq!(parse("show Welcome everyone"), Action::ShowText("Welcome everyone".into()));
        assert_eq!(parse("tell them I will be right back"), Action::ShowText("I will be right back".into()));
        assert_eq!(parse("snap left"), Action::PressKeys("win+left".into()));
        assert_eq!(parse("play pause"), Action::PressKeys("media_play_pause".into()));
        let chain = parse_chain("open notepad and type hello world");
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], Action::Open("notepad".into()));
        assert_eq!(chain[1], Action::TypeText("hello world".into()));
        assert_eq!(parse("create four chrome windows"), Action::TileWindows { app: "chrome".into(), count: 4 });
        assert_eq!(parse("click Save"), Action::ClickNamed("Save".into()));
        assert_eq!(parse("click on OK"), Action::ClickNamed("OK".into()));
        assert!(matches!(parse("Click on Personalization within Settings."), Action::Unknown(_)));
        assert_eq!(parse("please open calculator"), Action::Open("calculator".into()));
        assert_eq!(parse("what time is it?"), Action::Time);
        assert_eq!(parse("copy"), Action::PressKeys("ctrl+c".into()));
        assert_eq!(parse("move mouse to 300,200"), Action::MoveTo(300, 200));
    }

    #[test]
    fn titles_and_help_use_clean_unicode() {
        let titles = [
            parse("search for cute cats"),
            parse("type hello world"),
            parse("double click"),
            parse("note buy milk"),
            parse("dance wildly"),
        ];
        for action in &titles {
            let title = action.title();
            assert!(!title.contains('\u{FFFD}'), "replacement char in title: {title}");
        }
        assert_eq!(parse("search for cute cats").title(), "Search Google for \u{201c}cute cats\u{201d}");
        assert_eq!(parse("type hello world").title(), "Type \u{201c}hello world\u{201d}");
        assert_eq!(parse("double click").title(), "Left click \u{00d7}2");
        assert!(help_text().contains(" \u{00b7} "));
        assert!(!help_text().contains('\u{FFFD}'));
        assert_eq!(parse("clear notes"), Action::ClearNotes);
        assert_eq!(parse("stop"), Action::Stop);
        assert_eq!(parse("mute"), Action::Volume("mute".into()));
    }

    #[test]
    fn local_time_and_screenshot_helpers_work() {
        let mut logs: Vec<String> = Vec::new();
        let mut log = |line: String| logs.push(line);
        let time = execute(&Action::Time, "balanced", &mut log).expect("time query should succeed");
        assert!(time.starts_with("It is ") && time.ends_with('.'), "unexpected time result: {time}");
        let shot = execute(&Action::Screenshot, "balanced", &mut log).expect("screenshot should succeed");
        assert!(shot.contains("PNG verified"), "unexpected screenshot result: {shot}");
        // The produced PNG path is quoted in the log-free result; verify via the directory.
        let dir = capture_dir();
        let newest = fs::read_dir(&dir)
            .expect("capture dir exists")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "png").unwrap_or(false))
            .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
            .expect("a capture PNG exists");
        assert!(verify_png(&newest).is_ok());
        assert!(!logs.is_empty());
    }

    #[test]
    fn cursor_speed_settings_are_ordered() {
        let deliberate = cursor_speed_px_per_sec("deliberate");
        let balanced = cursor_speed_px_per_sec("balanced");
        let fast = cursor_speed_px_per_sec("fast");
        let fallback = cursor_speed_px_per_sec("unknown");
        assert_eq!(deliberate, 2600.0);
        assert_eq!(balanced, 5200.0);
        assert_eq!(fast, 0.0);
        assert!(deliberate.is_finite() && balanced.is_finite());
        assert!(deliberate >= 1.0 && deliberate < balanced);
        assert_eq!(fallback, balanced);
    }

    #[test]
    fn cursor_move_timing_matches_recovered_formulas() {
        use crate::win::{
            cursor_effective_distance, cursor_ease_exponential, cursor_ease_smoothstep,
            cursor_move_duration_ns, CURSOR_EASE_DENOM,
        };
        // Calibrated at 600 points: ln(1 + 600/100) * 600 / ln(7) = 600 exactly.
        assert!((cursor_effective_distance(600.0) - 600.0).abs() < 1e-9);
        assert_eq!(cursor_effective_distance(0.0), 0.0);
        // 600 points at 5200 pt/s = 0.115384615... s, rounded up to a whole nanosecond.
        let ns = cursor_move_duration_ns(600.0, 5200.0);
        assert_eq!(ns, 115_384_616);
        // 600 points at 2600 pt/s is twice as long.
        assert_eq!(cursor_move_duration_ns(600.0, 2600.0), 230_769_231);
        // Fast preset (0) and rates above 5200 pt/s move immediately; minimum explicit rate is 1.
        assert_eq!(cursor_move_duration_ns(600.0, 0.0), 0);
        assert_eq!(cursor_move_duration_ns(600.0, 5200.1), 0);
        assert!(cursor_move_duration_ns(600.0, 1.0) > 0);
        // Curve endpoints and normaliser: 1 - 8*e^-7.
        assert_eq!(cursor_ease_exponential(0.0), 0.0);
        assert!((cursor_ease_exponential(1.0) - 1.0).abs() < 1e-12);
        assert!((1.0 - 8.0 * (-7.0_f64).exp() - CURSOR_EASE_DENOM).abs() < 1e-15);
        assert_eq!(cursor_ease_smoothstep(0.0), 0.0);
        assert_eq!(cursor_ease_smoothstep(0.5), 0.5);
        assert_eq!(cursor_ease_smoothstep(1.0), 1.0);
    }
}
