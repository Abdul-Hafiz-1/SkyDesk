//! Rapid Research-to-Action & Procedural Knowledge Engine.
//!
//! Two-level intelligence gate (keeps familiar tasks instant, zero extra latency!):
//! - `ExecuteImmediately`: known deterministic operation (no web search!).
//! - `ReuseCached(Procedure)`: fresh verified procedure exists (still validate initial state!).
//! - `InspectFirst`: slight uncertainty — check live UIA/CDP/screen first.
//! - `ResearchTargeted { query, reason }`: unfamiliar/ambiguous workflow or after initial failure.
//!
//! Zero paid APIs: reuses `crate::info_tools::search_web_info` & `fetch_page_text`.
//! Never stores unverified instructions as proven procedures!

#![allow(dead_code)]

use crate::info_tools;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_PROCEDURE_TTL_SECS: u64 = 14 * 24 * 3600; // 14 days
pub const MAX_PROCEDURES: usize = 200;

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Procedure {
    pub id: String,
    pub app_id: String,
    #[serde(default)]
    pub app_version: Option<String>,
    pub feature: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub initial_state: String,
    pub steps: Vec<String>,
    #[serde(default)]
    pub interaction_methods: Vec<String>,
    #[serde(default)]
    pub expected_intermediate: Vec<String>,
    #[serde(default)]
    pub expected_final: String,
    #[serde(default)]
    pub verification_method: String,
    #[serde(default)]
    pub source_url: String,
    /// `"official_doc" | "help_page" | "github" | "web_snippet" | "observed_success"`
    #[serde(default)]
    pub source_kind: String,
    pub confidence: f32,
    pub verified: bool,
    pub verified_at_ms: u128,
    pub ttl_secs: u64,
    #[serde(default)]
    pub limitations: String,
    #[serde(default)]
    pub use_count: u32,
    #[serde(default)]
    pub fail_count: u32,
}

impl Procedure {
    pub fn is_fresh(&self, now_ms: u128) -> bool {
        if !self.verified || self.fail_count >= 2 {
            return false;
        }
        let age_secs = now_ms.saturating_sub(self.verified_at_ms) / 1000;
        age_secs <= self.ttl_secs as u128
    }

    pub fn major_version(v: &str) -> Option<&str> {
        let t = v.trim();
        if t.is_empty() {
            return None;
        }
        t.split('.').next()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplicabilityStatus {
    Applicable,
    Outdated,
    VersionMismatch,
    InitialStateMismatch,
}

#[derive(Debug, Clone, Serialize)]
pub enum ResearchDecision {
    ExecuteImmediately { reason: String },
    ReuseCached { procedure: Procedure, reason: String },
    InspectFirst { reason: String },
    ResearchTargeted { query: String, reason: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct ResearchReport {
    pub ok: bool,
    pub cached: bool,
    pub query: String,
    pub app_id: String,
    pub app_version: Option<String>,
    pub source_url: String,
    pub source_kind: String,
    pub extracted_steps: Vec<String>,
    pub confidence: f32,
    pub elapsed_ms: u64,
    pub note: String,
}

fn tokenize(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2)
        .filter(|w| !matches!(*w, "the" | "and" | "for" | "how" | "with" | "from" | "this" | "that" | "into" | "app" | "application"))
        .map(String::from)
        .collect()
}

fn default_store_path() -> PathBuf {
    crate::settings::data_dir().join("procedures.json")
}

pub struct ProceduralKnowledgeEngine {
    path: PathBuf,
    persist: bool,
    items: Vec<Procedure>,
}

impl ProceduralKnowledgeEngine {
    pub fn load_default() -> Self {
        let path = default_store_path();
        let items = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<Procedure>>(&s).ok())
            .unwrap_or_default();
        Self { path, persist: true, items }
    }

    pub fn in_memory(path: Option<PathBuf>) -> Self {
        let (p, persist) = match path {
            Some(pb) => (pb, true),
            None => (PathBuf::new(), false),
        };
        Self { path: p, persist, items: Vec::new() }
    }

    fn save(&self) {
        if !self.persist {
            return;
        }
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.items) {
            let _ = fs::write(&self.path, json);
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Refuses to persist unverified procedures!
    pub fn record_verified(&mut self, mut proc_entry: Procedure) -> Result<String, String> {
        if !proc_entry.verified {
            return Err("Refused to cache unverified procedure. Verify outcome against live UI first.".to_string());
        }
        if proc_entry.steps.is_empty() {
            return Err("Procedure must contain at least one actionable step.".to_string());
        }
        if proc_entry.app_id.trim().is_empty() || proc_entry.feature.trim().is_empty() {
            return Err("Procedure requires non-empty `app_id` and `feature`.".to_string());
        }
        proc_entry.app_id = proc_entry.app_id.trim().to_lowercase();
        if proc_entry.verified_at_ms == 0 {
            proc_entry.verified_at_ms = now_ms();
        }
        if proc_entry.ttl_secs == 0 {
            proc_entry.ttl_secs = DEFAULT_PROCEDURE_TTL_SECS;
        }
        if proc_entry.keywords.is_empty() {
            proc_entry.keywords = tokenize(&proc_entry.feature);
        }
        if proc_entry.id.is_empty() {
            proc_entry.id = format!("{}_{}", proc_entry.app_id.replace(' ', "_"), now_ms());
        }
        // Replace existing procedure for same (app_id, feature) instead of duplicating.
        let feat_low = proc_entry.feature.trim().to_lowercase();
        self.items.retain(|p| !(p.app_id == proc_entry.app_id && p.feature.trim().to_lowercase() == feat_low));
        let id = proc_entry.id.clone();
        self.items.push(proc_entry);
        if self.items.len() > MAX_PROCEDURES {
            self.items.sort_by_key(|p| p.verified_at_ms);
            let drop_n = self.items.len() - MAX_PROCEDURES;
            self.items.drain(0..drop_n);
        }
        self.save();
        Ok(id)
    }

    pub fn lookup(&mut self, app_id: &str, app_version: Option<&str>, query: &str) -> Option<Procedure> {
        let now = now_ms();
        let app_low = app_id.trim().to_lowercase();
        let q_tokens = tokenize(query);
        let mut best_idx: Option<(f32, usize)> = None;

        for (i, p) in self.items.iter().enumerate() {
            if !p.is_fresh(now) {
                continue;
            }
            if !app_low.is_empty() && p.app_id != app_low && !p.app_id.contains(&app_low) && !app_low.contains(&p.app_id) {
                continue;
            }
            if let (Some(want_v), Some(have_v)) = (app_version, p.app_version.as_deref()) {
                if let (Some(wm), Some(hm)) = (Procedure::major_version(want_v), Procedure::major_version(have_v)) {
                    if wm != hm {
                        continue;
                    }
                }
            }
            let p_tokens = if p.keywords.is_empty() { tokenize(&p.feature) } else { p.keywords.clone() };
            let overlap = q_tokens.iter().filter(|t| p_tokens.iter().any(|pt| pt == *t)).count();
            if overlap == 0 && !p.feature.to_lowercase().contains(&query.trim().to_lowercase()) {
                continue;
            }
            let score = overlap as f32 + p.confidence;
            if best_idx.map(|(bs, _)| score > bs).unwrap_or(true) {
                best_idx = Some((score, i));
            }
        }
        if let Some((_, idx)) = best_idx {
            self.items[idx].use_count += 1;
            self.save();
            return Some(self.items[idx].clone());
        }
        None
    }

    /// Validates whether a cached procedure still applies to the live desktop state before replay.
    pub fn validate_against_screen(
        proc_entry: &Procedure,
        app_version: Option<&str>,
        visible_text: &str,
        now_override_ms: Option<u128>,
    ) -> ApplicabilityStatus {
        let now = now_override_ms.unwrap_or_else(now_ms);
        if !proc_entry.is_fresh(now) {
            return ApplicabilityStatus::Outdated;
        }
        if let (Some(want_v), Some(have_v)) = (app_version, proc_entry.app_version.as_deref()) {
            if let (Some(wm), Some(hm)) = (Procedure::major_version(want_v), Procedure::major_version(have_v)) {
                if wm != hm {
                    return ApplicabilityStatus::VersionMismatch;
                }
            }
        }
        let init = proc_entry.initial_state.trim().to_lowercase();
        if !init.is_empty() && !visible_text.trim().is_empty() {
            let vis_low = visible_text.to_lowercase();
            let req_tokens = tokenize(&init);
            if !req_tokens.is_empty() && !req_tokens.iter().any(|t| vis_low.contains(t)) {
                return ApplicabilityStatus::InitialStateMismatch;
            }
        }
        ApplicabilityStatus::Applicable
    }

    pub fn invalidate(&mut self, id: &str, reason: &str) -> bool {
        if let Some(p) = self.items.iter_mut().find(|p| p.id == id) {
            p.fail_count += 2;
            p.limitations = if p.limitations.is_empty() {
                format!("Invalidated: {reason}")
            } else {
                format!("{} | Invalidated: {reason}", p.limitations)
            };
            self.save();
            return true;
        }
        false
    }
}

static GLOBAL_ENGINE: OnceLock<Mutex<ProceduralKnowledgeEngine>> = OnceLock::new();

pub fn global() -> &'static Mutex<ProceduralKnowledgeEngine> {
    GLOBAL_ENGINE.get_or_init(|| Mutex::new(ProceduralKnowledgeEngine::load_default()))
}

/// Fast, zero-LLM decision gate deciding whether to execute immediately, reuse a verified
/// cached procedure, inspect live UI first, or run a targeted web search.
pub fn decide_strategy(
    instruction: &str,
    app_id: &str,
    app_version: Option<&str>,
    initial_attempt_failed: bool,
) -> ResearchDecision {
    let low = instruction.trim().to_lowercase();

    // Known deterministic operations NEVER search the web!
    let fast_known = matches!(
        crate::agent::intent_engine::recognize_fast_intent(instruction),
        crate::agent::intent_engine::FastIntent::ListRunning
            | crate::agent::intent_engine::FastIntent::SnapWindow { .. }
            | crate::agent::intent_engine::FastIntent::WindowState { .. }
            | crate::agent::intent_engine::FastIntent::ActivateApp { .. }
            | crate::agent::intent_engine::FastIntent::OpenApp { remainder: None, .. }
    ) || low.starts_with("what time")
        || low.starts_with("timer")
        || low.starts_with("start a timer")
        || low.starts_with("scroll ")
        || low.starts_with("type ")
        || low.starts_with("press ");

    if fast_known && !initial_attempt_failed {
        return ResearchDecision::ExecuteImmediately {
            reason: "Deterministic known operation — zero search needed.".into(),
        };
    }

    // Check verified procedural cache next.
    if !initial_attempt_failed && !app_id.trim().is_empty() {
        let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = g.lookup(app_id, app_version, instruction) {
            return ResearchDecision::ReuseCached {
                procedure: p,
                reason: "Fresh verified procedure found; validate initial state before executing.".into(),
            };
        }
    }

    // Research immediately after a failed attempt or for unfamiliar configuration/feature tasks.
    let needs_doc_clue = initial_attempt_failed
        || low.contains("how to")
        || low.contains("enable ")
        || low.contains("disable ")
        || low.contains("configure ")
        || low.contains("set up ")
        || low.contains("turn on ")
        || low.contains("turn off ")
        || low.contains("export ")
        || low.contains("shortcut for ")
        || low.contains("where is ");

    if needs_doc_clue {
        let ver_part = app_version.map(|v| format!(" {v}")).unwrap_or_default();
        let app_part = if app_id.trim().is_empty() { String::new() } else { format!("{} ", app_id.trim()) };
        return ResearchDecision::ResearchTargeted {
            query: format!("{app_part}{ver_part}{} official documentation steps", instruction.trim()).trim().to_string(),
            reason: if initial_attempt_failed {
                "Initial attempt failed — researching documented procedure.".into()
            } else {
                "Unfamiliar feature/configuration task — quick targeted research.".into()
            },
        };
    }

    ResearchDecision::InspectFirst {
        reason: "Inspect live UI first; research only if control or workflow is unclear.".into(),
    }
}

/// Classifies source authority for ranking documentation results.
pub fn classify_source_kind(url: &str) -> (&'static str, f32) {
    let u = url.to_lowercase();
    if u.contains("learn.microsoft.com")
        || u.contains("support.microsoft.com")
        || u.contains("support.google.com")
        || u.contains("support.brave.com")
        || u.contains("docs.")
        || u.contains("developer.")
        || u.contains("help.")
    {
        ("official_doc", 0.85)
    } else if u.contains("github.com") {
        ("github", 0.72)
    } else if u.contains("wikipedia.org") {
        ("help_page", 0.60)
    } else if u.is_empty() {
        ("web_snippet", 0.45)
    } else {
        ("web_snippet", 0.55)
    }
}

/// Extracts concise, actionable steps from documentation text (never walls of prose!).
pub fn extract_actionable_steps(text: &str, max_steps: usize) -> Vec<String> {
    let mut steps = Vec::new();
    let verbs = [
        "open ", "click ", "select ", "press ", "go to ", "navigate ", "choose ", "turn on ",
        "turn off ", "enable ", "disable ", "toggle ", "type ", "enter ", "scroll ", "switch ",
        "set ", "check ", "uncheck ", "save ", "run ", "tap ", "drag ",
    ];

    for raw in text.split(&['\n', '.'][..]) {
        let s = raw.trim().trim_start_matches(|c: char| c.is_ascii_digit() || c == ')' || c == '-' || c == '•' || c == '*').trim();
        if s.len() < 12 || s.len() > 140 {
            continue;
        }
        let low = s.to_lowercase();
        if verbs.iter().any(|v| low.starts_with(v) || low.contains(&format!(" {v}")))
            || s.contains(" -> ")
            || s.contains(" > ")
            || s.contains("→")
        {
            if !steps.iter().any(|x: &String| x.eq_ignore_ascii_case(s)) {
                steps.push(s.to_string());
                if steps.len() >= max_steps {
                    break;
                }
            }
        }
    }
    steps
}

/// Performs rapid, zero-cost targeted web research reusing `info_tools::search_web_info`
/// (and optional single official/GitHub `fetch_page_text`). Never fakes results when offline.
pub fn research_procedure(app_name: &str, app_version: Option<&str>, task_goal: &str) -> ResearchReport {
    let started = Instant::now();
    let app_id = app_name.trim().to_lowercase();

    // Check fresh verified cache first!
    if !app_id.is_empty() {
        let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = g.lookup(&app_id, app_version, task_goal) {
            return ResearchReport {
                ok: true,
                cached: true,
                query: task_goal.to_string(),
                app_id,
                app_version: cached.app_version,
                source_url: cached.source_url,
                source_kind: cached.source_kind,
                extracted_steps: cached.steps,
                confidence: cached.confidence,
                elapsed_ms: started.elapsed().as_millis() as u64,
                note: "Reused fresh verified procedural cache. Confirm initial state on live screen before executing.".into(),
            };
        }
    }

    let ver_str = app_version.map(|v| format!(" {v}")).unwrap_or_default();
    let query = format!("{} {}{} how to steps", app_name.trim(), task_goal.trim(), ver_str)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let (snippet_text, urls) = match info_tools::search_web_info(&query) {
        Ok(res) => res,
        Err(e) => {
            return ResearchReport {
                ok: false,
                cached: false,
                query,
                app_id,
                app_version: app_version.map(String::from),
                source_url: String::new(),
                source_kind: "offline".into(),
                extracted_steps: Vec::new(),
                confidence: 0.0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                note: format!("Research unavailable ({e}). Inspect live UI directly instead."),
            };
        }
    };

    // Rank best authoritative URL (prefer official docs / GitHub).
    let mut best_url = String::new();
    let mut best_kind = "web_snippet";
    let mut best_conf = 0.45_f32;
    for item in &urls {
        let extracted = item
            .rsplit('(')
            .next()
            .map(|x| x.trim_end_matches(')').trim())
            .filter(|x| x.starts_with("http"))
            .unwrap_or("");
        if !extracted.is_empty() {
            let (kind, conf) = classify_source_kind(extracted);
            if conf > best_conf || best_url.is_empty() {
                best_url = extracted.to_string();
                best_kind = kind;
                best_conf = conf;
            }
        }
    }

    let mut steps = extract_actionable_steps(&snippet_text, 6);
    if steps.len() < 2 && !best_url.is_empty() {
        if let Ok(page_text) = info_tools::fetch_page_text(&best_url) {
            let from_page = extract_actionable_steps(&page_text, 6);
            if !from_page.is_empty() {
                steps = from_page;
            }
        }
    }

    let ok = !steps.is_empty() || !best_url.is_empty();
    let note = if !steps.is_empty() {
        "Validate each extracted step against the live UI before acting. Call save_procedure ONLY after verifying success.".to_string()
    } else if ok {
        "Found reference URL but no structured steps; inspect the live UI or fetch_page before acting.".to_string()
    } else {
        "No documented steps returned by zero-key web search; inspect the live UI directly or try a more specific query.".to_string()
    };

    ResearchReport {
        ok,
        cached: false,
        query,
        app_id,
        app_version: app_version.map(String::from),
        source_url: best_url,
        source_kind: best_kind.to_string(),
        extracted_steps: steps,
        confidence: if ok { best_conf } else { 0.0 },
        elapsed_ms: started.elapsed().as_millis() as u64,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_gate_skips_research_for_known_ops_and_targets_unfamiliar() {
        assert!(matches!(
            decide_strategy("list open windows", "explorer", None, false),
            ResearchDecision::ExecuteImmediately { .. }
        ));
        assert!(matches!(
            decide_strategy("maximize notepad", "notepad", None, false),
            ResearchDecision::ExecuteImmediately { .. }
        ));
        assert!(matches!(
            decide_strategy("enable hardware acceleration in settings", "myapp_unknown", None, false),
            ResearchDecision::ResearchTargeted { .. }
        ));
        assert!(matches!(
            decide_strategy("click export", "myapp_unknown", None, true),
            ResearchDecision::ResearchTargeted { .. }
        ));
    }

    #[test]
    fn cache_refuses_unverified_and_handles_reuse_version_mismatch_and_invalidation() {
        let mut eng = ProceduralKnowledgeEngine::in_memory(None);
        let unverified = Procedure {
            id: "u1".into(),
            app_id: "acme".into(),
            app_version: Some("2.1".into()),
            feature: "Enable dark mode".into(),
            keywords: vec!["dark".into(), "mode".into()],
            initial_state: "Settings".into(),
            steps: vec!["Open Settings".into(), "Click Appearance".into()],
            interaction_methods: vec!["uia".into()],
            expected_intermediate: vec!["Appearance panel".into()],
            expected_final: "Dark mode enabled".into(),
            verification_method: "uia_toggle".into(),
            source_url: "https://docs.acme.example".into(),
            source_kind: "official_doc".into(),
            confidence: 0.85,
            verified: false,
            verified_at_ms: now_ms(),
            ttl_secs: 3600,
            limitations: String::new(),
            use_count: 0,
            fail_count: 0,
        };
        assert!(eng.record_verified(unverified.clone()).is_err(), "unverified procedure must be rejected");

        let mut verified = unverified;
        verified.verified = true;
        let id = eng.record_verified(verified).unwrap();
        let found = eng.lookup("acme", Some("2.3"), "enable dark mode").expect("major version 2.x matches");
        assert_eq!(found.id, id);

        // Version mismatch rejects major version jump 3.x vs 2.x
        assert!(eng.lookup("acme", Some("3.0"), "enable dark mode").is_none());
        assert_eq!(
            ProceduralKnowledgeEngine::validate_against_screen(&found, Some("3.0"), "Settings", None),
            ApplicabilityStatus::VersionMismatch
        );
        // Initial state mismatch detected before blind replay
        assert_eq!(
            ProceduralKnowledgeEngine::validate_against_screen(&found, Some("2.1"), "Login Screen", None),
            ApplicabilityStatus::InitialStateMismatch
        );
        assert_eq!(
            ProceduralKnowledgeEngine::validate_against_screen(&found, Some("2.1"), "Settings Window", None),
            ApplicabilityStatus::Applicable
        );
        // Outdated TTL check
        let future = found.verified_at_ms + 7_200_000;
        assert_eq!(
            ProceduralKnowledgeEngine::validate_against_screen(&found, Some("2.1"), "Settings", Some(future)),
            ApplicabilityStatus::Outdated
        );
        // Invalidation prevents stale reuse
        assert!(eng.invalidate(&id, "UI moved in update"));
        assert!(eng.lookup("acme", Some("2.1"), "enable dark mode").is_none());
    }

    #[test]
    fn extracts_concise_steps_and_prefers_official_docs() {
        assert_eq!(classify_source_kind("https://learn.microsoft.com/en-us/windows/").0, "official_doc");
        assert_eq!(classify_source_kind("https://github.com/org/repo").0, "github");
        let text = "1. Open Settings > System.\n2. Scroll down to Display.\n3. Toggle Night light on.\nJust a random note.";
        let steps = extract_actionable_steps(text, 6);
        assert!(steps.len() >= 3, "got {steps:?}");
        assert!(steps[0].to_lowercase().contains("open settings"));
    }
}
