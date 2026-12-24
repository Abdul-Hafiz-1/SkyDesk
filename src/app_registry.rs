//! Intelligent Windows Application Discovery & Multi-Stage Resolution (`ApplicationRegistry`).
//!
//! Discovers real installed and running applications efficiently without blind full-filesystem scans:
//! 1. Start Menu shortcuts (`.lnk` in `%ProgramData%` and `%APPDATA%`)
//! 2. Registry `App Paths` (`HKLM` / `HKCU`)
//! 3. Registry `Uninstall` entries (`HKLM` 64-bit, `WOW6432Node`, `HKCU`)
//! 4. Windows Store / UWP apps (`shell:AppsFolder\<AppID>` via cached `Get-StartApps`)
//! 5. Currently running visible windows & processes (`win::list_windows_detailed`)
//! 6. Session `last_used` metadata persisted to `%LOCALAPPDATA%\SkyDesk\app_cache.json`.
//!
//! Multi-stage resolver:
//!   Stage 1: Exact (display name, exe name/stem, alias)
//!   Stage 2: Normalized (case, punctuation, spacing, vendor prefixes)
//!   Stage 3: Fuzzy (Levenshtein + token similarity for typos & STT variants)
//!   Stage 4: Semantic ("my browser", "code editor", "app I used earlier")
//!   Stage 5: Disambiguation (selects top match only when confidence & margin are high).

#![allow(dead_code)]

use crate::settings::data_dir;
use crate::win;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CACHE_TTL_SECS: u64 = 6 * 3600;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppEntry {
    pub display_name: String,
    pub exe_name: String,
    pub exe_path: String,
    pub shortcut_path: String,
    pub app_id: String, // Store / AUMID for `shell:AppsFolder\<app_id>`
    pub publisher: String,
    pub install_location: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>, // e.g. ["browser"], ["editor"], ["terminal"], ["files"]
    #[serde(default)]
    pub pids: Vec<u32>,
    #[serde(default)]
    pub hwnds: Vec<isize>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub last_used_secs: u64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchCandidate {
    pub display_name: String,
    pub exe_name: String,
    pub exe_path: String,
    pub shortcut_path: String,
    pub app_id: String,
    pub running: bool,
    pub confidence: f32,
    pub stage: String,
    pub reason: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolutionResult {
    pub ok: bool,
    pub query: String,
    pub ambiguous: bool,
    pub selected: Option<MatchCandidate>,
    pub candidates: Vec<MatchCandidate>,
    pub clarification: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppOpenResult {
    pub ok: bool,
    pub verified: bool,
    pub already_running: bool,
    pub action: String, // "activated" | "launched" | "clarify" | "not_found" | "error"
    pub display_name: String,
    pub window_title: String,
    pub window_state: String,
    pub hwnd: isize,
    pub confidence: f32,
    pub stage: String,
    pub launch_method: String,
    pub elapsed_ms: u64,
    pub message: String,
    pub candidates: Vec<MatchCandidate>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RegistryCache {
    updated_secs: u64,
    apps: Vec<AppEntry>,
    #[serde(default)]
    usage: HashMap<String, u64>,
    #[serde(default)]
    last_used_order: Vec<String>,
}

pub struct ApplicationRegistry {
    cache: RegistryCache,
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path() -> PathBuf {
    data_dir().join("app_cache.json")
}

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    let trimmed = out.trim();
    // Strip common trailing ".exe" token
    trimmed.strip_suffix(" exe").unwrap_or(trimmed).to_string()
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn strip_vendor_noise(norm: &str) -> String {
    const NOISE: &[&str] = &[
        "microsoft ",
        "google ",
        "adobe ",
        "windows ",
        "the ",
        "app",
        "desktop",
        "setup",
        "launcher",
        "64 bit",
        "x64",
        "x86",
    ];
    let mut s = norm.to_string();
    for p in NOISE {
        if let Some(rest) = s.strip_prefix(p) {
            if !rest.trim().is_empty() {
                s = rest.trim().to_string();
            }
        }
    }
    s
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn sim_score(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let max_len = a.chars().count().max(b.chars().count());
    let dist = levenshtein(a, b);
    1.0 - (dist as f32 / max_len as f32)
}

fn token_jaccard(a: &str, b: &str) -> f32 {
    let ta: HashSet<&str> = a.split_whitespace().collect();
    let tb: HashSet<&str> = b.split_whitespace().collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f32;
    let union = ta.union(&tb).count() as f32;
    inter / union
}

fn infer_categories(display_name: &str, exe_stem: &str, publisher: &str) -> Vec<String> {
    let blob = format!("{} {} {}", display_name, exe_stem, publisher).to_lowercase();
    let mut cats = Vec::new();
    if ["chrome", "msedge", "microsoft edge", "firefox", "brave", "opera", "vivaldi", "arc browser"]
        .iter()
        .any(|k| blob.contains(k))
    {
        cats.push("browser".into());
    }
    if [
        "visual studio code",
        "vscode",
        "antigravity",
        "cursor",
        "pycharm",
        "intellij",
        "webstorm",
        "sublime",
        "notepad++",
        "neovim",
        "android studio",
        "zed",
    ]
    .iter()
    .any(|k| blob.contains(k))
        || exe_stem == "code"
    {
        cats.push("editor".into());
    }
    if ["windows terminal", "powershell", "command prompt", "cmd.exe", "git bash", "wezterm", "alacritty"]
        .iter()
        .any(|k| blob.contains(k))
        || exe_stem == "wt"
        || exe_stem == "cmd"
        || exe_stem == "pwsh"
    {
        cats.push("terminal".into());
    }
    if ["file explorer", "explorer"].iter().any(|k| exe_stem == *k || blob == *k) {
        cats.push("files".into());
    }
    if ["notepad", "wordpad", "microsoft word", "libreoffice writer"].iter().any(|k| blob.contains(k)) {
        cats.push("text".into());
    }
    if ["calculator", "calc"].iter().any(|k| exe_stem == *k || blob.contains("calculator")) {
        cats.push("calculator".into());
    }
    if ["settings", "ms-settings"].iter().any(|k| blob == *k || blob.starts_with("windows settings")) {
        cats.push("settings".into());
    }
    if ["spotify", "vlc", "media player", "itunes", "youtube music"].iter().any(|k| blob.contains(k)) {
        cats.push("media".into());
    }
    cats
}

fn semantic_category_for_query(norm_q: &str) -> Option<&'static str> {
    let q = norm_q.trim();
    if [
        "my browser", "the browser", "browser", "web browser", "internet browser", "installed browser",
    ]
    .contains(&q)
    {
        return Some("browser");
    }
    if [
        "my code editor", "the code editor", "code editor", "my editor", "the editor", "ide",
        "my ide", "coding app", "programming editor",
    ]
    .contains(&q)
    {
        return Some("editor");
    }
    if ["my terminal", "the terminal", "terminal", "shell", "command line", "console"].contains(&q) {
        return Some("terminal");
    }
    if ["file manager", "my files", "files", "explorer", "the file explorer"].contains(&q) {
        return Some("files");
    }
    if ["text editor", "note app", "my notepad"].contains(&q) {
        return Some("text");
    }
    if ["calculator", "calc app", "my calculator"].contains(&q) {
        return Some("calculator");
    }
    if ["system settings", "pc settings", "windows settings", "my settings", "settings"].contains(&q) {
        return Some("settings");
    }
    None
}

fn is_previous_app_query(norm_q: &str) -> bool {
    matches!(
        norm_q,
        "previous app"
            | "the previous app"
            | "previous application"
            | "last app"
            | "the last app"
            | "app i used earlier"
            | "application i used earlier"
            | "the app i was using earlier"
            | "the application i was using earlier"
            | "app i was using"
            | "go back to previous app"
    )
}

fn extract_exe_from_icon(raw: &str) -> String {
    let cleaned = raw.trim().trim_matches('"');
    let without_idx = cleaned.split(',').next().unwrap_or(cleaned).trim().trim_matches('"');
    if without_idx.to_lowercase().ends_with(".exe") {
        without_idx.to_string()
    } else {
        String::new()
    }
}

fn is_uninstall_noise(name: &str) -> bool {
    let low = name.to_lowercase();
    [
        "update for",
        "security update",
        "redistributable",
        "runtime",
        "sdk",
        "driver",
        "hotfix",
        "kb",
        "visual c++",
        "net desktop",
        "uninstall ",
        "help ",
    ]
    .iter()
    .any(|k| low.contains(k))
}

#[cfg(windows)]
fn create_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn create_no_window(_cmd: &mut Command) {}

/// Scans Start Menu `.lnk` directories recursively (fast, bounded, NOT full filesystem).
fn scan_start_menu_shortcuts() -> Vec<AppEntry> {
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(pd).join("Microsoft/Windows/Start Menu/Programs"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(ad).join("Microsoft/Windows/Start Menu/Programs"));
    }
    let mut out = Vec::new();
    let mut stack = roots;
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        if visited > 400 {
            break;
        }
        visited += 1;
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("lnk")).unwrap_or(false) {
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                if stem.is_empty() || stem.to_lowercase().contains("uninstall") || stem.to_lowercase().starts_with("readme") {
                    continue;
                }
                let cats = infer_categories(&stem, &normalize(&stem), "");
                out.push(AppEntry {
                    display_name: stem,
                    exe_name: String::new(),
                    exe_path: String::new(),
                    shortcut_path: path.to_string_lossy().to_string(),
                    app_id: String::new(),
                    publisher: String::new(),
                    install_location: String::new(),
                    aliases: Vec::new(),
                    categories: cats,
                    pids: Vec::new(),
                    hwnds: Vec::new(),
                    running: false,
                    last_used_secs: 0,
                    source: "start_menu".into(),
                });
            }
        }
    }
    out
}

/// Discovers Registry `App Paths`, `Uninstall` entries, and Windows Store/UWP `Get-StartApps`
/// in ONE fast hidden PowerShell JSON invocation (cached 6 hours on disk).
fn scan_registry_and_store_apps() -> Vec<AppEntry> {
    #[cfg(not(windows))]
    {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        let script = r#"
$ErrorActionPreference='SilentlyContinue'
[Console]::OutputEncoding=[System.Text.Encoding]::UTF8
$res = [System.Collections.Generic.List[object]]::new()

# 1. Registry App Paths
foreach ($rk in @('HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\*', 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\*')) {
  Get-ItemProperty $rk | ForEach-Object {
    $exe = [string]$_.'(default)'
    if (-not $exe) { return }
    $exe = $exe.Trim('"')
    $name = [System.IO.Path]::GetFileNameWithoutExtension($_.PSChildName)
    $res.Add(@{ d=$name; e=$_.PSChildName; p=$exe; pub=''; loc=''; id=''; src='app_paths' })
  }
}

# 2. Registry Uninstall entries
foreach ($uk in @(
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
  'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
  'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
)) {
  Get-ItemProperty $uk | ForEach-Object {
    if (-not $_.DisplayName) { return }
    if ($_.SystemComponent -eq 1) { return }
    $res.Add(@{
      d=[string]$_.DisplayName;
      e='';
      p=[string]$_.DisplayIcon;
      pub=[string]$_.Publisher;
      loc=[string]$_.InstallLocation;
      id='';
      src='uninstall_reg'
    })
  }
}

# 3. Windows Store / UWP / StartApps (gives exact AppID for shell:AppsFolder launching!)
Get-StartApps | ForEach-Object {
  $res.Add(@{ d=[string]$_.Name; e=''; p=''; pub=''; loc=''; id=[string]$_.AppID; src='start_apps' })
}

$res | ConvertTo-Json -Compress -Depth 3
"#;
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script]);
        create_no_window(&mut cmd);
        let Ok(out) = cmd.output() else { return Vec::new() };
        if !out.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(text.trim()) else {
            return Vec::new();
        };
        let mut items = Vec::with_capacity(arr.len());
        for v in arr {
            let d = v.get("d").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            if d.is_empty() {
                continue;
            }
            let src = v.get("src").and_then(|x| x.as_str()).unwrap_or("registry").to_string();
            if src == "uninstall_reg" && is_uninstall_noise(&d) {
                continue;
            }
            let raw_p = v.get("p").and_then(|x| x.as_str()).unwrap_or("").trim();
            let exe_path = if src == "uninstall_reg" {
                extract_exe_from_icon(raw_p)
            } else {
                raw_p.trim_matches('"').to_string()
            };
            let mut exe_name = v.get("e").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            if exe_name.is_empty() && !exe_path.is_empty() {
                exe_name = Path::new(&exe_path)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
            }
            let pub_name = v.get("pub").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let loc = v.get("loc").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let app_id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let stem = Path::new(&exe_name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let cats = infer_categories(&d, &stem.to_lowercase(), &pub_name);
            items.push(AppEntry {
                display_name: d,
                exe_name,
                exe_path,
                shortcut_path: String::new(),
                app_id,
                publisher: pub_name,
                install_location: loc,
                aliases: Vec::new(),
                categories: cats,
                pids: Vec::new(),
                hwnds: Vec::new(),
                running: false,
                last_used_secs: 0,
                source: src,
            });
        }
        items
    }
}

fn merge_entries(base: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut by_key: HashMap<String, AppEntry> = HashMap::new();
    let mut exe_to_key: HashMap<String, String> = HashMap::new();
    for entry in base {
        let name_key = compact(&strip_vendor_noise(&normalize(&entry.display_name)));
        let exe_stem_key = Path::new(&entry.exe_name)
            .file_stem()
            .map(|s| compact(&s.to_string_lossy()))
            .unwrap_or_default();
        let existing_key = if !exe_stem_key.is_empty() {
            exe_to_key.get(&exe_stem_key).cloned()
        } else {
            None
        }
        .or_else(|| {
            if !name_key.is_empty() && by_key.contains_key(&name_key) {
                Some(name_key.clone())
            } else {
                None
            }
        });
        let key = existing_key.unwrap_or_else(|| {
            if !name_key.is_empty() {
                name_key
            } else {
                exe_stem_key.clone()
            }
        });
        if key.is_empty() {
            continue;
        }
        if !exe_stem_key.is_empty() {
            exe_to_key.entry(exe_stem_key).or_insert_with(|| key.clone());
        }
        if let Some(existing) = by_key.get_mut(&key) {
            if existing.exe_path.is_empty() && !entry.exe_path.is_empty() {
                existing.exe_path = entry.exe_path;
            }
            if existing.exe_name.is_empty() && !entry.exe_name.is_empty() {
                existing.exe_name = entry.exe_name;
            }
            if existing.shortcut_path.is_empty() && !entry.shortcut_path.is_empty() {
                existing.shortcut_path = entry.shortcut_path;
            }
            if existing.app_id.is_empty() && !entry.app_id.is_empty() {
                existing.app_id = entry.app_id;
            }
            if existing.publisher.is_empty() && !entry.publisher.is_empty() {
                existing.publisher = entry.publisher;
            }
            if existing.install_location.is_empty() && !entry.install_location.is_empty() {
                existing.install_location = entry.install_location;
            }
            if existing.display_name.len() < entry.display_name.len()
                && entry.source != "app_paths"
                && !entry.display_name.contains('(')
            {
                let old = existing.display_name.clone();
                if !existing.aliases.contains(&old) {
                    existing.aliases.push(old);
                }
                existing.display_name = entry.display_name;
            } else if existing.display_name.to_lowercase() != entry.display_name.to_lowercase()
                && !existing.aliases.iter().any(|a| a.eq_ignore_ascii_case(&entry.display_name))
            {
                existing.aliases.push(entry.display_name);
            }
            for c in entry.categories {
                if !existing.categories.contains(&c) {
                    existing.categories.push(c);
                }
            }
            if !existing.source.contains(&entry.source) {
                existing.source = format!("{}+{}", existing.source, entry.source);
            }
        } else {
            by_key.insert(key, entry);
        }
    }
    let mut list: Vec<AppEntry> = by_key.into_values().collect();
    list.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
    list
}

fn score_entry(entry: &AppEntry, raw_q: &str, norm_q: &str, comp_q: &str, sem_cat: Option<&str>) -> Option<(f32, &'static str, String)> {
    let q_low = raw_q.trim().to_lowercase();
    let d_low = entry.display_name.trim().to_lowercase();
    let exe_low = entry.exe_name.trim().to_lowercase();
    let stem_low = Path::new(&exe_low)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    // Stage 1: Exact matching
    if d_low == q_low || (!exe_low.is_empty() && exe_low == q_low) || (!stem_low.is_empty() && stem_low == q_low) {
        return Some((1.0, "exact", format!("exact match on {}", entry.display_name)));
    }
    if entry.aliases.iter().any(|a| a.eq_ignore_ascii_case(raw_q.trim())) {
        return Some((0.99, "exact", format!("exact alias match on {}", entry.display_name)));
    }

    // Stage 2: Normalized matching
    let d_norm = normalize(&entry.display_name);
    let d_core = strip_vendor_noise(&d_norm);
    let q_core = strip_vendor_noise(norm_q);
    let d_comp = compact(&entry.display_name);
    let core_comp = compact(&d_core);
    let q_comp_core = compact(&q_core);

    if d_norm == norm_q || (!d_core.is_empty() && d_core == q_core) {
        return Some((0.96, "normalized", format!("normalized match on {}", entry.display_name)));
    }
    if !comp_q.is_empty() && (d_comp == comp_q || core_comp == q_comp_core || (!stem_low.is_empty() && compact(&stem_low) == comp_q)) {
        return Some((0.95, "normalized", format!("spacing/punctuation match on {}", entry.display_name)));
    }
    if entry.aliases.iter().any(|a| compact(a) == comp_q || normalize(a) == norm_q) {
        return Some((0.94, "normalized", format!("normalized alias match on {}", entry.display_name)));
    }
    // Clean word-prefix or word-boundary containment (e.g. "chrome" in "google chrome", "edge" in "microsoft edge")
    if norm_q.len() >= 3 {
        let d_words: Vec<&str> = d_norm.split_whitespace().collect();
        let q_words: Vec<&str> = norm_q.split_whitespace().collect();
        if q_words.len() == 1 && d_words.iter().any(|w| *w == q_words[0]) {
            let bonus = if entry.running { 0.03 } else { 0.0 };
            let penalty = (d_words.len().saturating_sub(1) as f32) * 0.03;
            return Some((
                (0.90 - penalty + bonus).clamp(0.75, 0.93),
                "normalized",
                format!("token match on {}", entry.display_name),
            ));
        }
        if q_words.len() > 1 && q_words.iter().all(|qw| d_words.iter().any(|dw| dw == qw)) {
            return Some((0.91, "normalized", format!("all-word match on {}", entry.display_name)));
        }
    }

    // Stage 4: Semantic category matching (check before fuzzy so "my browser" maps to browser, not random app)
    if let Some(cat) = sem_cat {
        if entry.categories.iter().any(|c| c == cat) {
            let mut s = 0.84f32;
            if entry.running {
                s += 0.06;
            }
            if entry.last_used_secs > 0 {
                s += 0.04;
            }
            return Some((
                s.min(0.93),
                "semantic",
                format!("semantic category '{cat}'{}", if entry.running { " (running)" } else { "" }),
            ));
        }
    }

    // Stage 3: Fuzzy matching (handles typos & STT variants like "crom" -> "chrome", "anti grafity" -> "antigravity")
    if comp_q.len() >= 4 {
        let s1 = sim_score(comp_q, &d_comp);
        let s2 = sim_score(&q_comp_core, &core_comp);
        let s3 = if !stem_low.is_empty() { sim_score(comp_q, &compact(&stem_low)) } else { 0.0 };
        let s4 = token_jaccard(norm_q, &d_norm);
        let best = s1.max(s2).max(s3).max(s4);
        if best >= 0.72 {
            let adj = (best * 0.94 + if entry.running { 0.02 } else { 0.0 }).min(0.92);
            return Some((
                adj,
                "fuzzy",
                format!("fuzzy match ({:.0}% similarity) on {}", best * 100.0, entry.display_name),
            ));
        }
    }
    None
}

impl ApplicationRegistry {
    pub fn load_or_build() -> Self {
        let cache = fs::read_to_string(cache_path())
            .ok()
            .and_then(|s| serde_json::from_str::<RegistryCache>(&s).ok())
            .unwrap_or_default();
        let stale = cache.apps.is_empty() || epoch_secs().saturating_sub(cache.updated_secs) > CACHE_TTL_SECS;
        if stale {
            let mut reg = Self { cache };
            reg.refresh();
            reg
        } else {
            let mut reg = Self { cache };
            reg.sync_running_state();
            reg
        }
    }

    #[cfg(test)]
    pub fn from_entries(apps: Vec<AppEntry>) -> Self {
        Self {
            cache: RegistryCache {
                updated_secs: epoch_secs(),
                apps,
                usage: HashMap::new(),
                last_used_order: Vec::new(),
            },
        }
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string(&self.cache) {
            let _ = fs::write(cache_path(), json);
        }
    }

    pub fn refresh(&mut self) {
        let mut collected = scan_start_menu_shortcuts();
        collected.extend(scan_registry_and_store_apps());
        let mut merged = merge_entries(collected);
        for app in &mut merged {
            let key = compact(&app.display_name);
            if let Some(&ts) = self.cache.usage.get(&key) {
                app.last_used_secs = ts;
            }
        }
        self.cache.apps = merged;
        self.cache.updated_secs = epoch_secs();
        self.sync_running_state();
        self.save();
    }

    /// Incrementally updates running status, PIDs, and HWNDs from live Win32 windows
    /// (zero slow PowerShell/filesystem work!).
    pub fn sync_running_state(&mut self) {
        #[cfg(not(windows))]
        {
            return;
        }
        #[cfg(windows)]
        {
            for app in &mut self.cache.apps {
                app.running = false;
                app.pids.clear();
                app.hwnds.clear();
            }
            let live = win::list_windows_detailed();
            for w in live {
                let w_stem = w.exe_stem.to_lowercase();
                let mut matched = false;
                for app in &mut self.cache.apps {
                    let a_stem = Path::new(&app.exe_name)
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    let matches_exe = !w_stem.is_empty() && !a_stem.is_empty() && w_stem == a_stem;
                    let matches_path = !w.exe_path.is_empty()
                        && !app.exe_path.is_empty()
                        && w.exe_path.eq_ignore_ascii_case(&app.exe_path);
                    let matches_title = !w.title.is_empty()
                        && app.display_name.len() >= 4
                        && w.title.to_lowercase().contains(&app.display_name.to_lowercase());
                    if matches_exe || matches_path || (matches_title && a_stem.is_empty()) {
                        app.running = true;
                        if w.pid != 0 && !app.pids.contains(&w.pid) {
                            app.pids.push(w.pid);
                        }
                        if !app.hwnds.contains(&w.hwnd) {
                            app.hwnds.push(w.hwnd);
                        }
                        matched = true;
                    }
                }
                if !matched && !w.exe_stem.is_empty() {
                    let display = if !w.title.is_empty() {
                        w.title.split(" - ").last().unwrap_or(&w.exe_stem).trim().to_string()
                    } else {
                        w.exe_stem.clone()
                    };
                    let cats = infer_categories(&display, &w_stem, "");
                    self.cache.apps.push(AppEntry {
                        display_name: display,
                        exe_name: format!("{}.exe", w.exe_stem),
                        exe_path: w.exe_path,
                        shortcut_path: String::new(),
                        app_id: String::new(),
                        publisher: String::new(),
                        install_location: String::new(),
                        aliases: Vec::new(),
                        categories: cats,
                        pids: if w.pid != 0 { vec![w.pid] } else { Vec::new() },
                        hwnds: vec![w.hwnd],
                        running: true,
                        last_used_secs: 0,
                        source: "running_window".into(),
                    });
                }
            }
        }
    }

    pub fn record_used(&mut self, display_name: &str) {
        let now = epoch_secs();
        let key = compact(display_name);
        self.cache.usage.insert(key.clone(), now);
        self.cache.last_used_order.retain(|k| k != &key);
        self.cache.last_used_order.push(key.clone());
        if self.cache.last_used_order.len() > 20 {
            self.cache.last_used_order.remove(0);
        }
        if let Some(app) = self.cache.apps.iter_mut().find(|a| compact(&a.display_name) == key) {
            app.last_used_secs = now;
        }
        self.save();
    }

    pub fn len(&self) -> usize {
        self.cache.apps.len()
    }

    pub fn search_cached(&self, query: &str, limit: usize) -> Vec<MatchCandidate> {
        let norm_q = normalize(query);
        let comp_q = compact(query);
        let sem_cat = semantic_category_for_query(&norm_q);
        let mut hits: Vec<MatchCandidate> = Vec::new();
        for app in &self.cache.apps {
            if let Some((conf, stage, reason)) = score_entry(app, query, &norm_q, &comp_q, sem_cat) {
                hits.push(MatchCandidate {
                    display_name: app.display_name.clone(),
                    exe_name: app.exe_name.clone(),
                    exe_path: app.exe_path.clone(),
                    shortcut_path: app.shortcut_path.clone(),
                    app_id: app.app_id.clone(),
                    running: app.running,
                    confidence: (conf * 100.0).round() / 100.0,
                    stage: stage.into(),
                    reason,
                    source: app.source.clone(),
                });
            }
        }
        hits.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.running.cmp(&a.running))
        });
        hits.truncate(limit.clamp(1, 20));
        hits
    }

    pub fn search(&mut self, query: &str, limit: usize) -> Vec<MatchCandidate> {
        self.sync_running_state();
        self.search_cached(query, limit)
    }

    fn resolve_with_candidates(&self, query: &str, candidates: Vec<MatchCandidate>) -> ResolutionResult {
        if candidates.is_empty() {
            return ResolutionResult {
                ok: false,
                query: query.to_string(),
                ambiguous: false,
                selected: None,
                candidates,
                clarification: format!("I couldn't find an installed or running application matching “{query}”."),
            };
        }

        let top = &candidates[0];
        let runner_up = candidates.get(1);
        let gap = runner_up.map(|r| top.confidence - r.confidence).unwrap_or(1.0);

        // Stage 5: Disambiguation — pick automatically ONLY when confidence & margin are clear!
        let clear_win = top.confidence >= 0.94 || (top.confidence >= 0.78 && gap >= 0.08);
        if clear_win {
            ResolutionResult {
                ok: true,
                query: query.to_string(),
                ambiguous: false,
                selected: Some(top.clone()),
                candidates,
                clarification: String::new(),
            }
        } else {
            let opts: Vec<String> = candidates.iter().take(3).map(|c| c.display_name.clone()).collect();
            ResolutionResult {
                ok: false,
                query: query.to_string(),
                ambiguous: true,
                selected: None,
                candidates,
                clarification: format!("Did you mean {}?", opts.join(", ")),
            }
        }
    }

    #[cfg(test)]
    pub fn resolve_cached(&self, query: &str) -> ResolutionResult {
        let candidates = self.search_cached(query, 5);
        self.resolve_with_candidates(query, candidates)
    }

    pub fn resolve(&mut self, query: &str) -> ResolutionResult {
        self.sync_running_state();
        let norm_q = normalize(query);

        // Stage 4 special case: "the application I used earlier" / "previous app"
        if is_previous_app_query(&norm_q) {
            if let Some(prev_key) = self.cache.last_used_order.iter().rev().nth(1).or_else(|| self.cache.last_used_order.last()) {
                if let Some(app) = self.cache.apps.iter().find(|a| compact(&a.display_name) == *prev_key) {
                    let cand = MatchCandidate {
                        display_name: app.display_name.clone(),
                        exe_name: app.exe_name.clone(),
                        exe_path: app.exe_path.clone(),
                        shortcut_path: app.shortcut_path.clone(),
                        app_id: app.app_id.clone(),
                        running: app.running,
                        confidence: 0.90,
                        stage: "semantic".into(),
                        reason: "most recently used prior app from session history".into(),
                        source: app.source.clone(),
                    };
                    return ResolutionResult {
                        ok: true,
                        query: query.to_string(),
                        ambiguous: false,
                        selected: Some(cand.clone()),
                        candidates: vec![cand],
                        clarification: String::new(),
                    };
                }
            }
        }

        let candidates = self.search_cached(query, 5);
        self.resolve_with_candidates(query, candidates)
    }

    pub fn list_running(&mut self) -> Vec<win::DetailedWindow> {
        #[cfg(windows)]
        {
            win::list_windows_detailed()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    pub fn open_app(&mut self, query: &str, cancel: &AtomicBool) -> AppOpenResult {
        let t0 = std::time::Instant::now();
        let res = self.resolve(query);
        if res.ambiguous {
            return AppOpenResult {
                ok: false,
                verified: false,
                already_running: false,
                action: "clarify".into(),
                display_name: String::new(),
                window_title: String::new(),
                window_state: String::new(),
                hwnd: 0,
                confidence: res.candidates.first().map(|c| c.confidence).unwrap_or(0.0),
                stage: "disambiguation".into(),
                launch_method: String::new(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
                message: res.clarification,
                candidates: res.candidates,
            };
        }
        let Some(target) = res.selected else {
            return AppOpenResult {
                ok: false,
                verified: false,
                already_running: false,
                action: "not_found".into(),
                display_name: String::new(),
                window_title: String::new(),
                window_state: String::new(),
                hwnd: 0,
                confidence: 0.0,
                stage: "none".into(),
                launch_method: String::new(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
                message: res.clarification,
                candidates: res.candidates,
            };
        };

        // 1. Check if ALREADY RUNNING and activate preserving exact window state!
        #[cfg(windows)]
        {
            let before_windows = win::list_windows_detailed();
            let exe_stem = Path::new(&target.exe_name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let d_low = target.display_name.to_lowercase();

            let matching_running: Vec<win::DetailedWindow> = before_windows
                .iter()
                .filter(|w| {
                    (!exe_stem.is_empty() && w.exe_stem == exe_stem)
                        || (!target.exe_path.is_empty() && w.exe_path.eq_ignore_ascii_case(&target.exe_path))
                        || (d_low.len() >= 4 && w.title.to_lowercase().contains(&d_low))
                })
                .cloned()
                .collect();

            if !matching_running.is_empty() {
                // Prefer non-minimized sibling window when multiple exist!
                let pick = matching_running
                    .iter()
                    .find(|w| w.state != "minimized")
                    .unwrap_or(&matching_running[0]);
                match win::activate_hwnd_preserving_state(pick.hwnd) {
                    Ok((title, st, fg_ok)) => {
                        self.record_used(&target.display_name);
                        let msg = if st == win::WindowState::Minimized {
                            format!("{} is already running (minimized — state preserved).", target.display_name)
                        } else if fg_ok {
                            format!("Activated running {} ({}, state preserved).", target.display_name, st.as_str())
                        } else {
                            format!("{} is already running ({}).", target.display_name, st.as_str())
                        };
                        return AppOpenResult {
                            ok: true,
                            verified: true,
                            already_running: true,
                            action: "activated".into(),
                            display_name: target.display_name,
                            window_title: title,
                            window_state: st.as_str().to_string(),
                            hwnd: pick.hwnd,
                            confidence: target.confidence,
                            stage: target.stage,
                            launch_method: "activate_existing_preserving_state".into(),
                            elapsed_ms: t0.elapsed().as_millis() as u64,
                            message: msg,
                            candidates: res.candidates,
                        };
                    }
                    Err(_) => {}
                }
            }

            // 2. Launch using the most reliable verified target:
            //    a) Verified direct exe_path
            //    b) Start Menu .lnk shortcut
            //    c) Windows Store / UWP `shell:AppsFolder\<AppID>`
            //    d) Executable name fallback
            let (launch_method, launch_res) = if !target.exe_path.is_empty() && Path::new(&target.exe_path).is_file() {
                let mut cmd = Command::new(&target.exe_path);
                create_no_window(&mut cmd);
                ("direct_exe", cmd.spawn().map(|_| ()).map_err(|e| e.to_string()))
            } else if !target.shortcut_path.is_empty() && Path::new(&target.shortcut_path).is_file() {
                let mut cmd = Command::new("cmd.exe");
                cmd.args(["/C", "start", "", &target.shortcut_path]);
                create_no_window(&mut cmd);
                ("start_menu_lnk", cmd.spawn().map(|_| ()).map_err(|e| e.to_string()))
            } else if !target.app_id.is_empty() {
                let apps_uri = format!("shell:AppsFolder\\{}", target.app_id);
                let mut cmd = Command::new("explorer.exe");
                cmd.arg(&apps_uri);
                create_no_window(&mut cmd);
                ("uwp_apps_folder", cmd.spawn().map(|_| ()).map_err(|e| e.to_string()))
            } else if !target.exe_name.is_empty() {
                let mut cmd = Command::new("cmd.exe");
                cmd.args(["/C", "start", "", &target.exe_name]);
                create_no_window(&mut cmd);
                ("exe_name", cmd.spawn().map(|_| ()).map_err(|e| e.to_string()))
            } else {
                ("none", Err("No launchable path, shortcut, or AppID found.".to_string()))
            };

            if let Err(err) = launch_res {
                return AppOpenResult {
                    ok: false,
                    verified: false,
                    already_running: false,
                    action: "error".into(),
                    display_name: target.display_name,
                    window_title: String::new(),
                    window_state: String::new(),
                    hwnd: 0,
                    confidence: target.confidence,
                    stage: target.stage,
                    launch_method: launch_method.into(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: format!("Failed to launch via {launch_method}: {err}"),
                    candidates: res.candidates,
                };
            }

            // 3. Asynchronous wait for a usable window (handles Store/launcher stub PIDs by matching
            //    display name, exe stem, OR any newly appeared top-level window!).
            let before_hwnds: HashSet<isize> = before_windows.iter().map(|w| w.hwnd).collect();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut found_win: Option<win::DetailedWindow> = None;
            while std::time::Instant::now() < deadline {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) || crate::security::is_killed() {
                    break;
                }
                thread::sleep(Duration::from_millis(120));
                let now_wins = win::list_windows_detailed();
                if let Some(w) = now_wins.iter().find(|w| {
                    let is_new = !before_hwnds.contains(&w.hwnd);
                    let m_stem = !exe_stem.is_empty() && w.exe_stem == exe_stem;
                    let m_title = d_low.len() >= 4 && w.title.to_lowercase().contains(&d_low);
                    (is_new && (m_stem || m_title)) || m_stem || m_title
                }) {
                    found_win = Some(w.clone());
                    break;
                }
            }

            self.record_used(&target.display_name);
            if let Some(w) = found_win {
                AppOpenResult {
                    ok: true,
                    verified: true,
                    already_running: false,
                    action: "launched".into(),
                    display_name: target.display_name,
                    window_title: w.title,
                    window_state: w.state,
                    hwnd: w.hwnd,
                    confidence: target.confidence,
                    stage: target.stage,
                    launch_method: launch_method.into(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: format!("Launched and verified via {launch_method}."),
                    candidates: res.candidates,
                }
            } else {
                AppOpenResult {
                    ok: true,
                    verified: false,
                    already_running: false,
                    action: "launched".into(),
                    display_name: target.display_name,
                    window_title: String::new(),
                    window_state: String::new(),
                    hwnd: 0,
                    confidence: target.confidence,
                    stage: target.stage,
                    launch_method: launch_method.into(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: format!("Launched via {launch_method}, but usable window did not appear within 5s."),
                    candidates: res.candidates,
                }
            }
        }
        #[cfg(not(windows))]
        {
            AppOpenResult {
                ok: false,
                verified: false,
                already_running: false,
                action: "error".into(),
                display_name: target.display_name,
                window_title: String::new(),
                window_state: String::new(),
                hwnd: 0,
                confidence: target.confidence,
                stage: target.stage,
                launch_method: "none".into(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
                message: "Application launching is only supported on Windows.".into(),
                candidates: res.candidates,
            }
        }
    }
}

static GLOBAL_REG: OnceLock<Mutex<ApplicationRegistry>> = OnceLock::new();

pub fn global() -> &'static Mutex<ApplicationRegistry> {
    GLOBAL_REG.get_or_init(|| Mutex::new(ApplicationRegistry::load_or_build()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_registry() -> ApplicationRegistry {
        ApplicationRegistry::from_entries(vec![
            AppEntry {
                display_name: "Google Chrome".into(),
                exe_name: "chrome.exe".into(),
                exe_path: "C:/Program Files/Google/Chrome/Application/chrome.exe".into(),
                categories: vec!["browser".into()],
                source: "test".into(),
                ..Default::default()
            },
            AppEntry {
                display_name: "Visual Studio Code".into(),
                exe_name: "Code.exe".into(),
                exe_path: "C:/Users/Test/AppData/Local/Programs/Microsoft VS Code/Code.exe".into(),
                categories: vec!["editor".into()],
                source: "test".into(),
                ..Default::default()
            },
            AppEntry {
                display_name: "Antigravity".into(),
                exe_name: "Antigravity.exe".into(),
                categories: vec!["editor".into()],
                source: "test".into(),
                ..Default::default()
            },
            AppEntry {
                display_name: "Zettlekasten Note".into(),
                exe_name: "zkn_win.exe".into(), // display name != exe name!
                source: "test".into(),
                ..Default::default()
            },
            AppEntry {
                display_name: "HyperStudio Pro".into(),
                exe_name: "hstudio_pro.exe".into(),
                source: "test".into(),
                ..Default::default()
            },
            AppEntry {
                display_name: "HyperStudio Lite".into(),
                exe_name: "hstudio_lite.exe".into(),
                source: "test".into(),
                ..Default::default()
            },
        ])
    }

    #[test]
    fn resolves_exact_normalized_fuzzy_stt_display_ne_exe_and_semantic() {
        let reg = sample_registry();

        // Exact
        let r1 = reg.resolve_cached("Google Chrome");
        assert!(r1.ok && r1.selected.as_ref().unwrap().stage == "exact");

        // Unusual name / STT spacing variation
        let r2 = reg.resolve_cached("anti gravity");
        assert!(r2.ok && r2.selected.as_ref().unwrap().display_name == "Antigravity");

        // Misspelled STT variant
        let r3 = reg.resolve_cached("google crom");
        assert!(r3.ok && r3.selected.as_ref().unwrap().display_name == "Google Chrome");

        // Display name != executable name
        let r4 = reg.resolve_cached("zettlekasten note");
        assert!(r4.ok && r4.selected.as_ref().unwrap().exe_name == "zkn_win.exe");

        // Semantic description
        let r5 = reg.resolve_cached("my browser");
        assert!(r5.ok && r5.selected.as_ref().unwrap().display_name == "Google Chrome");
        assert_eq!(r5.selected.as_ref().unwrap().stage, "semantic");

        // Ambiguous similar names trigger concise clarification instead of guessing!
        let r6 = reg.resolve_cached("HyperStudio");
        assert!(!r6.ok && r6.ambiguous && r6.clarification.contains("HyperStudio"));

        // Completely unrelated query never launches a random app!
        let r7 = reg.resolve_cached("totally_nonexistent_xyzzy_app_999");
        assert!(!r7.ok && !r7.ambiguous && r7.selected.is_none());
    }
}
