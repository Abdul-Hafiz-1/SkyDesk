//! Cost-protected free-tier provider registry, HTTP error classifier, cooldown tracker,
//! usage budget accounting, and waterfall orchestrator.
//!
//! Strict zero-cost rules (verified 2026-12-23):
//! - **Excluded:** Cerebras (requires payment method; $5/30-day trial only) and Grok/xAI (paid/credit-based).
//! - **Eligible free tiers:**
//!   1. Google AI Studio — Gemini API / Live (no credit card; per-project RPM/TPM/RPD caps)
//!   2. Groq — `openai/gpt-oss-20b`, `openai/gpt-oss-120b`, `qwen/qwen3.8-27b` (no credit card; 30 RPM / 1,000 RPD)
//!   3. Local-only offline fallback (Ollama CPU optional or deterministic local engine)

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderErrorKind {
    RateLimited,    // HTTP 429
    AuthFailed,     // HTTP 401
    Forbidden,      // HTTP 403
    InvalidRequest, // HTTP 400
    ServerError,    // HTTP 5xx
    Timeout,
    Network,
    EmptyResponse,
    NotEligible,    // Paid / non-allowlisted model or excluded provider
    BudgetExceeded,
    Cooldown,
}

impl ProviderErrorKind {
    pub fn from_http_status(code: u32) -> Option<Self> {
        match code {
            429 => Some(Self::RateLimited),
            401 => Some(Self::AuthFailed),
            403 => Some(Self::Forbidden),
            400 => Some(Self::InvalidRequest),
            500..=599 => Some(Self::ServerError),
            _ => None,
        }
    }

    pub fn cooldown_duration(self) -> Option<Duration> {
        match self {
            Self::RateLimited => Some(Duration::from_secs(60)),
            Self::AuthFailed | Self::Forbidden => Some(Duration::from_secs(300)),
            Self::ServerError => Some(Duration::from_secs(20)),
            Self::Timeout | Self::Network => Some(Duration::from_secs(10)),
            _ => None,
        }
    }

    pub fn is_retryable_once(self) -> bool {
        matches!(self, Self::ServerError | Self::Timeout | Self::Network)
    }
}

/// Verified ongoing free-tier model allowlist per provider (no credit card required).
pub fn is_free_model_allowed(provider: &str, model: &str) -> bool {
    let m = model.trim().to_lowercase();
    match provider {
        "ollama" => true, // 100% local CPU
        "groq" => matches!(
            m.as_str(),
            "openai/gpt-oss-20b"
                | "openai/gpt-oss-120b"
                | "qwen/qwen3.8-27b"
                | "whisper-large-v3"
                | "whisper-large-v3-turbo"
        ),
        "gemini" => {
            m.starts_with("gemini-2.5-flash")
                || m.starts_with("gemini-2.0-flash")
                || m.starts_with("gemini-3.5-flash")
                || m == "gemini-live-1"
                || m.starts_with("gemini-live-")
        }
        "openrouter" => m.ends_with(":free"),
        // Explicitly reject Cerebras (trial/card required) and Grok/xAI (credit-based).
        _ => false,
    }
}

pub fn default_free_model(provider: &str) -> &'static str {
    match provider {
        "groq" => "openai/gpt-oss-20b",
        "gemini" => "gemini-2.5-flash",
        "openrouter" => "google/gemma-4-26b-a4b-it:free",
        "ollama" => "qwen2.5:1.5b",
        _ => "",
    }
}

/// Explicit per-model capabilities — never infer image/vision support from provider name alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub text: bool,
    pub vision: bool,
    pub tools: bool,
    pub streaming: bool,
    pub local: bool,
}

pub fn model_capabilities(provider: &str, model: &str) -> ProviderCapabilities {
    let m = model.trim().to_lowercase();
    match provider {
        "gemini" => {
            let vision = m.starts_with("gemini-2.5-flash")
                || m.starts_with("gemini-2.0-flash")
                || m.starts_with("gemini-3.5-flash");
            ProviderCapabilities { text: true, vision, tools: true, streaming: false, local: false }
        }
        "groq" => {
            // Active free-tier Groq text models (`openai/gpt-oss-*`, `qwen/qwen3.8-27b`) are text-only.
            ProviderCapabilities { text: true, vision: false, tools: true, streaming: false, local: false }
        }
        "openrouter" => {
            let vision = m.contains("vl") || m.contains("vision") || m.contains("gemma-4");
            ProviderCapabilities { text: true, vision, tools: true, streaming: false, local: false }
        }
        "ollama" => {
            let vision = m.contains("-vl")
                || m.contains("vl:")
                || m.contains("llava")
                || m.contains("vision")
                || m.contains("moondream")
                || m.contains("minicpm-v")
                || m.contains("bakllava");
            ProviderCapabilities { text: true, vision, tools: true, streaming: false, local: true }
        }
        _ => ProviderCapabilities { text: false, vision: false, tools: false, streaming: false, local: false },
    }
}

/// Selects the first configured provider+model explicitly capable of image input.
pub fn select_vision_provider(
    primary_provider: &str,
    primary_model: &str,
    has_gemini_key: bool,
    local_only: bool,
    ollama_vision_model: Option<&str>,
) -> Option<(&'static str, String)> {
    // Prefer local Ollama vision when running local-only or explicitly selected with a VL model.
    if primary_provider == "ollama" {
        if let Some(om) = ollama_vision_model {
            if model_capabilities("ollama", om).vision {
                return Some(("ollama", om.to_string()));
            }
        }
        if model_capabilities("ollama", primary_model).vision {
            return Some(("ollama", primary_model.to_string()));
        }
    }
    if !local_only && has_gemini_key {
        let gm = if primary_provider == "gemini" && !primary_model.trim().is_empty() {
            primary_model.trim()
        } else {
            default_free_model("gemini")
        };
        if model_capabilities("gemini", gm).vision {
            return Some(("gemini", gm.to_string()));
        }
    }
    if let Some(om) = ollama_vision_model {
        if model_capabilities("ollama", om).vision {
            return Some(("ollama", om.to_string()));
        }
    }
    None
}

#[derive(Debug, Default)]
struct ProviderStats {
    requests: u64,
    est_tokens: u64,
    errors: u64,
    rate_limits: u64,
    cooldown_until: Option<Instant>,
    last_error: Option<String>,
}

#[derive(Default)]
pub struct RegistryState {
    stats: HashMap<String, ProviderStats>,
}

static STATE: OnceLock<Mutex<RegistryState>> = OnceLock::new();

fn state() -> &'static Mutex<RegistryState> {
    STATE.get_or_init(|| Mutex::new(RegistryState::default()))
}

pub fn is_on_cooldown(provider: &str) -> bool {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .stats
        .get(provider)
        .and_then(|s| s.cooldown_until)
        .is_some_and(|until| Instant::now() < until)
}

pub fn check_budget(provider: &str, max_daily_requests: u64) -> bool {
    if max_daily_requests == 0 {
        return true;
    }
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .stats
        .get(provider)
        .map(|s| s.requests < max_daily_requests)
        .unwrap_or(true)
}

pub fn clear_cooldown(provider: &str) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.stats.get_mut(provider) {
        entry.cooldown_until = None;
    }
}

pub fn clear_all_cooldowns() {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    for entry in guard.stats.values_mut() {
        entry.cooldown_until = None;
    }
}

pub fn record_success(provider: &str, est_tokens: u64) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.stats.entry(provider.to_string()).or_default();
    entry.requests += 1;
    entry.est_tokens += est_tokens;
    entry.cooldown_until = None;
    entry.last_error = None;
}

pub fn record_failure(provider: &str, kind: ProviderErrorKind, msg: String) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.stats.entry(provider.to_string()).or_default();
    entry.errors += 1;
    if kind == ProviderErrorKind::RateLimited {
        entry.rate_limits += 1;
    }
    if let Some(dur) = kind.cooldown_duration() {
        entry.cooldown_until = Some(Instant::now() + dur);
    }
    entry.last_error = Some(crate::security::redact_secrets(&msg));
}

pub fn usage_summary(provider: &str) -> (u64, u64, u64, bool) {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    match guard.stats.get(provider) {
        Some(s) => (
            s.requests,
            s.est_tokens,
            s.rate_limits,
            s.cooldown_until.is_some_and(|u| Instant::now() < u),
        ),
        None => (0, 0, 0, false),
    }
}

/// Ordered waterfall for text inference: primary configured free provider → other eligible free providers.
pub fn text_waterfall(primary: &str, has_groq_key: bool, has_gemini_key: bool, ollama_enabled: bool) -> Vec<&'static str> {
    let mut order: Vec<&'static str> = Vec::new();
    let push_if = |list: &mut Vec<&'static str>, p: &'static str, ok: bool| {
        if ok && !list.contains(&p) {
            list.push(p);
        }
    };
    match primary {
        "groq" => push_if(&mut order, "groq", has_groq_key),
        "gemini" => push_if(&mut order, "gemini", has_gemini_key),
        "ollama" => push_if(&mut order, "ollama", ollama_enabled),
        _ => {}
    }
    push_if(&mut order, "groq", has_groq_key);
    push_if(&mut order, "gemini", has_gemini_key);
    push_if(&mut order, "ollama", ollama_enabled);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_free_tier_allowlist_and_excludes_paid() {
        assert!(is_free_model_allowed("groq", "openai/gpt-oss-20b"));
        assert!(is_free_model_allowed("groq", "qwen/qwen3.8-27b"));
        assert!(!is_free_model_allowed("groq", "llama-3.1-8b-instant")); // transitioned off free tier
        assert!(is_free_model_allowed("gemini", "gemini-2.5-flash"));
        assert!(is_free_model_allowed("gemini", "gemini-live-1"));
        assert!(!is_free_model_allowed("gemini", "gemini-pro-paid"));
        assert!(!is_free_model_allowed("cerebras", "gpt-oss-120b")); // excluded: requires card / trial only
        assert!(!is_free_model_allowed("grok", "grok-3-mini")); // excluded: credit-based
        assert!(is_free_model_allowed("openrouter", "google/gemma-4-26b-a4b-it:free"));
        assert!(!is_free_model_allowed("openrouter", "openai/gpt-4o"));
        assert!(is_free_model_allowed("ollama", "qwen2.5:1.5b"));
    }

    #[test]
    fn classifies_http_errors_and_cooldowns() {
        assert_eq!(ProviderErrorKind::from_http_status(429), Some(ProviderErrorKind::RateLimited));
        assert_eq!(ProviderErrorKind::from_http_status(401), Some(ProviderErrorKind::AuthFailed));
        assert_eq!(ProviderErrorKind::from_http_status(403), Some(ProviderErrorKind::Forbidden));
        assert_eq!(ProviderErrorKind::from_http_status(400), Some(ProviderErrorKind::InvalidRequest));
        assert_eq!(ProviderErrorKind::from_http_status(503), Some(ProviderErrorKind::ServerError));

        record_failure("test_cooldown_prov", ProviderErrorKind::RateLimited, "429 limit".into());
        assert!(is_on_cooldown("test_cooldown_prov"));
        record_success("test_cooldown_prov", 120);
        assert!(!is_on_cooldown("test_cooldown_prov"));
        let (req, tok, rl, cd) = usage_summary("test_cooldown_prov");
        assert_eq!(req, 1);
        assert_eq!(tok, 120);
        assert_eq!(rl, 1);
        assert!(!cd);
    }

    #[test]
    fn waterfall_skips_unconfigured_and_paid() {
        assert_eq!(text_waterfall("groq", true, true, false), vec!["groq", "gemini"]);
        assert_eq!(text_waterfall("grok", true, false, true), vec!["groq", "ollama"]);
        assert_eq!(text_waterfall("off", false, false, false), Vec::<&str>::new());
    }

    #[test]
    fn negotiates_vision_capabilities_explicitly() {
        assert!(!model_capabilities("groq", "openai/gpt-oss-20b").vision);
        assert!(model_capabilities("gemini", "gemini-2.5-flash").vision);
        assert!(model_capabilities("ollama", "qwen3-vl:2b").vision);
        assert!(!model_capabilities("ollama", "qwen2.5:1.5b").vision);

        // Text-only Groq with no Gemini and no local VL -> None (never pretend Groq sees images).
        assert_eq!(select_vision_provider("groq", "openai/gpt-oss-20b", false, false, None), None);
        // Gemini available -> selects Gemini.
        assert_eq!(
            select_vision_provider("groq", "openai/gpt-oss-20b", true, false, None),
            Some(("gemini", "gemini-2.5-flash".to_string()))
        );
        // Local-only skips Gemini even if key exists, uses Ollama VL if present.
        assert_eq!(
            select_vision_provider("ollama", "qwen3-vl:2b", true, true, Some("qwen3-vl:2b")),
            Some(("ollama", "qwen3-vl:2b".to_string()))
        );
        assert_eq!(select_vision_provider("groq", "openai/gpt-oss-20b", true, true, None), None);
    }
}
