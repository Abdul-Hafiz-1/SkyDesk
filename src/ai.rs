//! Cost-protected, zero-PowerShell AI brain powered by native WinHTTP (`crate::http`).
//! Enforces strict ongoing free-tier-only access via `crate::providers`:
//! - **Approved:** Groq (`openai/gpt-oss-20b`), Google AI Studio Gemini (`gemini-2.5-flash`), OpenRouter (`:free`), Ollama (local CPU).
//! - **Excluded:** Cerebras (card + $5/30-day trial only) and Grok/xAI (credit-based/paid).
//! - Enforces per-provider timeouts (`4.5 s` local Ollama fast-fail, `8.0 s` cloud), error classification,
//!   cooldowns, daily request budgets, waterfall fallback, and secret redaction.

use crate::http;
use crate::providers::{self, ProviderErrorKind};
use crate::settings::AppSettings;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::time::Instant;

const OLLAMA_TIMEOUT_MS: i32 = 4_500;
const HARD_TIMEOUT_MS: i32 = 8_000;

fn gemini_thinking_budget(model: &str, reasoning: &str) -> Option<u32> {
    if !model.starts_with("gemini-2.5-flash") {
        return None;
    }
    match reasoning {
        "high" => Some(512),
        "xhigh" | "2xhigh" | "3xhigh" | "max" => Some(1024),
        _ => Some(0), // 919 ms measured vs 8,871 ms default (saves Free-tier tokens too!)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiPlan {
    /// Short human-facing message to display in the live adaptive subtitle pill.
    #[serde(default)]
    pub reply: String,
    /// Optional SkyDesk desktop command to execute immediately.
    #[serde(default)]
    pub command: String,
    /// Normalized 0–1000 visual click coordinate (Tier 2 vision only).
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub confidence: Option<f64>,
    /// Which free provider actually answered (for transparent UI badge).
    #[serde(default)]
    pub provider_used: String,
}

const SYSTEM_PROMPT: &str = r#"You are SkyDesk, a fast, free Windows desktop voice assistant.
Respond ONLY with a single compact JSON object (no markdown fences):
{"reply":"short message to show on screen","command":"optional desktop command or empty string"}

Allowed commands (empty string if answering directly):
- open <app or website>
- create <N> <app> windows
- search for <query>
- youtube <query>
- click <button/label name>  OR  click at X,Y
- double click / right click
- type <literal text>
- press <key chord like ctrl+s or alt+tab or win+left>
- scroll up 4 / scroll down 4
- volume up / volume down / mute
- play pause / next track / previous track
- screenshot
- note <text>
- show <large message for people viewing the screen>
- time
- stop

Keep "reply" crisp (max 1-2 short sentences)."#;

pub fn default_model(provider: &str) -> &'static str {
    providers::default_free_model(provider)
}

pub fn is_enabled(settings: &AppSettings) -> bool {
    if settings.local_only_mode {
        return settings.ai_provider == "ollama";
    }
    match settings.ai_provider.as_str() {
        "ollama" => true,
        "groq" => !settings.ai_api_key.trim().is_empty(),
        "gemini" => !settings.gemini_api_key.trim().is_empty() || !settings.ai_api_key.trim().is_empty(),
        "openrouter" => !settings.ai_api_key.trim().is_empty(),
        _ => false,
    }
}

fn gemini_key(settings: &AppSettings) -> &str {
    // Respect explicit user-selected DPAPI credential profile first (never auto-rotates!).
    let prof_name = settings.active_credential_profile.trim();
    if !prof_name.is_empty() {
        if let Some(p) = settings.credential_profiles.iter().find(|p| p.name.trim() == prof_name) {
            if !p.api_key.trim().is_empty() {
                return p.api_key.trim();
            }
        }
    }
    // When Gemini is selected as the main provider, prefer the visible `ai_api_key` field
    // so pasting a new key there is NEVER shadowed by a stale hidden `gemini_api_key`.
    if settings.ai_provider == "gemini" && !settings.ai_api_key.trim().is_empty() {
        settings.ai_api_key.trim()
    } else if !settings.gemini_api_key.trim().is_empty() {
        settings.gemini_api_key.trim()
    } else {
        ""
    }
}

fn groq_key(settings: &AppSettings) -> &str {
    if settings.ai_provider == "groq" {
        settings.ai_api_key.trim()
    } else {
        ""
    }
}

fn reasoning_hint(level: &str) -> &'static str {
    match level {
        "none" | "xlow" | "low" => "Respond immediately with the simplest working command.",
        "high" => "Think carefully through edge cases before choosing a command.",
        "xhigh" | "2xhigh" | "3xhigh" | "max" => {
            "Plan carefully, double-check target apps and wording, and prefer the most reliable action."
        }
        _ => "Be fast and direct.",
    }
}

fn speed_max_tokens(speed: &str) -> u32 {
    match speed {
        "fast" | "instant" => 160,
        "low" => 200,
        "medium" => 280,
        "high" => 420,
        "extra-high" => 600,
        "pro" => 800,
        "max" => 1024,
        _ => 180,
    }
}

fn reasoning_temperature(level: &str) -> f64 {
    match level {
        "xhigh" | "2xhigh" | "3xhigh" | "max" => 0.1,
        "high" => 0.15,
        _ => 0.2,
    }
}

/// Multi-turn agent step: sends real structured conversation history + tool results
/// across the free-tier provider waterfall (`primary -> fallback -> error`), preserving context!
pub fn ask_agent_step(
    user_prompt: &str,
    history: &[(crate::conversation::Role, String)],
    settings: &AppSettings,
) -> Result<(String, String), String> {
    let has_groq = !settings.local_only_mode && !groq_key(settings).is_empty();
    let has_gemini = !settings.local_only_mode && !gemini_key(settings).is_empty();
    let ollama_ok = settings.ai_provider == "ollama";
    let mut chain = providers::text_waterfall(&settings.ai_provider, has_groq, has_gemini, ollama_ok);
    if !settings.local_only_mode && settings.ai_provider == "openrouter" && !settings.ai_api_key.trim().is_empty() {
        chain.insert(0, "openrouter");
    }
    if chain.is_empty() {
        return Err("No eligible free AI provider is configured. Running in local-only mode.".to_string());
    }

    let app_kind = crate::agent::capabilities::classify_app(&crate::win::foreground_window_title());
    let dynamic_catalog = crate::agent::capabilities::tool_catalog_for_task(app_kind, user_prompt);
    let sys = format!(
        "You are SkyDesk, an intelligent, honest, context-aware Windows desktop AI agent.\n\
         Always use prior conversation history to resolve follow-ups (e.g. 'What about tomorrow?', 'the second one').\n\
         Never fabricate live data (use `get_weather`, `search_web`, `get_desktop_context`, `uia_snapshot`, `read_file`).\n\
         Never claim an action succeeded unless the tool result confirms ok=true.\n{}\n{}",
        dynamic_catalog,
        if settings.custom_instructions.trim().is_empty() {
            String::new()
        } else {
            format!("User instructions: {}", settings.custom_instructions.trim())
        }
    );

    // Honor the configured speed preset directly (no artificial .max(260) override!).
    let max_tokens = speed_max_tokens(&settings.model_speed);
    let temp = reasoning_temperature(&settings.reasoning);
    let est_in_chars: usize = sys.len() + user_prompt.len() + history.iter().map(|(_, s)| s.len()).sum::<usize>();
    crate::diagnostics::record(
        0,
        "ai_req_meta",
        true,
        format!(
            "catalog_bytes={} hist={} est_in_tok={} max_out_tok={} mem={:.1}MB",
            dynamic_catalog.len(),
            history.len(),
            crate::agent::context::estimate_tokens(est_in_chars),
            max_tokens,
            crate::win::process_memory_mb()
        ),
    );

    let mut errors = Vec::new();
    for prov in chain {
        if providers::is_on_cooldown(prov) {
            errors.push(format!("{prov}: cooling down"));
            continue;
        }
        if !providers::check_budget(prov, settings.max_daily_requests) {
            errors.push(format!("{prov}: daily budget reached"));
            continue;
        }
        let model = if prov == settings.ai_provider && !settings.ai_model.trim().is_empty() {
            settings.ai_model.trim().to_string()
        } else {
            providers::default_free_model(prov).to_string()
        };
        if !providers::is_free_model_allowed(prov, &model) {
            errors.push(format!("{prov}: model '{model}' not on free-tier allowlist"));
            continue;
        }

        let res: Result<(u32, String), String> = match prov {
            "ollama" => {
                let endpoint = if settings.ai_endpoint.trim().is_empty() {
                    "http://localhost:11434/api/chat"
                } else {
                    settings.ai_endpoint.trim()
                };
                let mut msgs = vec![json!({"role": "system", "content": sys})];
                for (r, txt) in history {
                    let role_s = match r {
                        crate::conversation::Role::User => "user",
                        crate::conversation::Role::Assistant => "assistant",
                        _ => "system",
                    };
                    msgs.push(json!({"role": role_s, "content": txt}));
                }
                msgs.push(json!({"role": "user", "content": user_prompt}));
                let body = json!({
                    "model": model,
                    "stream": false,
                    "keep_alive": "30m",
                    "format": "json",
                    "options": {"temperature": temp, "num_predict": max_tokens},
                    "messages": msgs
                });
                http::post_json_status(endpoint, None, &body.to_string(), OLLAMA_TIMEOUT_MS)
            }
            "gemini" => {
                let key = gemini_key(settings);
                let endpoint = format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
                );
                let mut contents = Vec::new();
                for (r, txt) in history {
                    let role_s = match r {
                        crate::conversation::Role::Assistant => "model",
                        _ => "user",
                    };
                    contents.push(json!({"role": role_s, "parts": [{"text": txt}]}));
                }
                contents.push(json!({"role": "user", "parts": [{"text": user_prompt}]}));
                let mut gen_cfg = json!({
                    "responseMimeType": "application/json",
                    "temperature": temp,
                    "maxOutputTokens": max_tokens
                });
                if let Some(budget) = gemini_thinking_budget(&model, &settings.reasoning) {
                    gen_cfg["thinkingConfig"] = json!({"thinkingBudget": budget});
                }
                let body = json!({
                    "systemInstruction": {"parts": [{"text": sys}]},
                    "contents": contents,
                    "generationConfig": gen_cfg
                });
                http::post_json_status(&endpoint, None, &body.to_string(), HARD_TIMEOUT_MS)
            }
            _ => {
                let key = if prov == "groq" { groq_key(settings) } else { settings.ai_api_key.trim() };
                let endpoint = if prov == "groq" {
                    "https://api.groq.com/openai/v1/chat/completions"
                } else {
                    "https://openrouter.ai/api/v1/chat/completions"
                };
                let mut msgs = vec![json!({"role": "system", "content": sys})];
                for (r, txt) in history {
                    let role_s = match r {
                        crate::conversation::Role::User => "user",
                        crate::conversation::Role::Assistant => "assistant",
                        _ => "system",
                    };
                    msgs.push(json!({"role": role_s, "content": txt}));
                }
                msgs.push(json!({"role": "user", "content": user_prompt}));
                let body = json!({
                    "model": model,
                    "temperature": temp,
                    "max_tokens": max_tokens,
                    "messages": msgs
                });
                http::post_json_status(endpoint, Some(key), &body.to_string(), HARD_TIMEOUT_MS)
            }
        };

        match res {
            Ok((status, resp_text)) => {
                if let Some(kind) = ProviderErrorKind::from_http_status(status) {
                    let safe = crate::security::redact_secrets(&resp_text);
                    providers::record_failure(prov, kind, safe.clone());
                    errors.push(format!("{prov}: {safe}"));
                    continue;
                }
                let raw_content = match prov {
                    "ollama" => serde_json::from_str::<serde_json::Value>(&resp_text)
                        .ok()
                        .and_then(|v| v.get("message")?.get("content")?.as_str().map(|s| s.to_string()))
                        .unwrap_or_default(),
                    "gemini" => serde_json::from_str::<serde_json::Value>(&resp_text)
                        .ok()
                        .and_then(|v| v.get("candidates")?.get(0)?.get("content")?.get("parts")?.get(0)?.get("text")?.as_str().map(|s| s.to_string()))
                        .unwrap_or_default(),
                    _ => serde_json::from_str::<serde_json::Value>(&resp_text)
                        .ok()
                        .and_then(|v| v.get("choices")?.get(0)?.get("message")?.get("content")?.as_str().map(|s| s.to_string()))
                        .unwrap_or_default(),
                };
                if raw_content.trim().is_empty() {
                    providers::record_failure(prov, ProviderErrorKind::EmptyResponse, "Empty response".into());
                    errors.push(format!("{prov}: empty response"));
                    continue;
                }
                let est = ((sys.len() + user_prompt.len() + raw_content.len()) / 4).max(1) as u64;
                providers::record_success(prov, est);
                return Ok((raw_content, prov.to_string()));
            }
            Err(e) => {
                let (kind, safe) = classify_transport_err(&e);
                providers::record_failure(prov, kind, safe.clone());
                errors.push(format!("{prov}: {safe}"));
            }
        }
    }
    Err(crate::security::redact_secrets(&errors.join(" | ")))
}

/// Text inference with strict free-tier waterfall (`primary → other eligible free providers`).
#[allow(dead_code)]
pub fn ask(prompt: &str, settings: &AppSettings) -> Result<AiPlan, String> {
    let fg = crate::win::foreground_window_title();
    let enriched = if fg.is_empty() || fg == "SkyDesk" {
        prompt.to_string()
    } else {
        format!("[Active window: {fg}] {prompt}")
    };

    let has_groq = !settings.local_only_mode && !groq_key(settings).is_empty();
    let has_gemini = !settings.local_only_mode && !gemini_key(settings).is_empty();
    let ollama_ok = settings.ai_provider == "ollama";
    let mut chain = providers::text_waterfall(&settings.ai_provider, has_groq, has_gemini, ollama_ok);
    if !settings.local_only_mode && settings.ai_provider == "openrouter" && !settings.ai_api_key.trim().is_empty() {
        chain.insert(0, "openrouter");
    }

    if chain.is_empty() {
        return Err("No eligible free AI provider is configured. Running in local-only mode.".to_string());
    }

    let mut errors = Vec::new();
    for prov in chain {
        if providers::is_on_cooldown(prov) {
            errors.push(format!("{prov}: cooling down after recent limit/error"));
            continue;
        }
        if !providers::check_budget(prov, settings.max_daily_requests) {
            errors.push(format!("{prov}: daily budget reached"));
            continue;
        }
        match call_provider(prov, &enriched, None, settings) {
            Ok(mut plan) => {
                plan.provider_used = prov.to_string();
                let est_tok = ((enriched.len() + plan.reply.len() + plan.command.len()) / 4).max(1) as u64;
                providers::record_success(prov, est_tok);
                return Ok(plan);
            }
            Err((kind, msg)) => {
                providers::record_failure(prov, kind, msg.clone());
                errors.push(format!("{prov}: {msg}"));
            }
        }
    }
    Err(crate::security::redact_secrets(&errors.join(" | ")))
}

/// Detects an optional locally installed Ollama vision model (e.g. `qwen3-vl:2b`) via `/api/tags`.
/// Fast timeout (600 ms); returns `None` if Ollama isn't running or has no VL model.
pub fn detect_local_ollama_vision(settings: &AppSettings) -> Option<String> {
    let base = if settings.ai_endpoint.trim().is_empty() {
        "http://127.0.0.1:11434"
    } else {
        settings.ai_endpoint.trim().trim_end_matches('/')
    };
    let url = format!("{base}/api/tags");
    let (status, body) = http::get_text_status(&url, 600).ok()?;
    if status != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let models = v.get("models")?.as_array()?;
    for m in models {
        if let Some(name) = m.get("name").and_then(|x| x.as_str()) {
            if providers::model_capabilities("ollama", name).vision {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Checks whether any configured/available provider can genuinely understand screenshots.
pub fn has_vision_capability(settings: &AppSettings) -> bool {
    let has_gemini = !settings.local_only_mode && !gemini_key(settings).is_empty();
    if providers::select_vision_provider(&settings.ai_provider, &settings.ai_model, has_gemini, settings.local_only_mode, None).is_some() {
        return true;
    }
    detect_local_ollama_vision(settings).is_some()
}

/// Tier 2 vision: negotiates an explicitly vision-capable provider (Gemini free tier OR
/// local Ollama VL model if running) and never treats a text-only provider as vision-capable.
pub fn ask_with_image(prompt: &str, image_path: &Path, settings: &AppSettings) -> Result<AiPlan, String> {
    let has_gemini = !settings.local_only_mode && !gemini_key(settings).is_empty();
    let ollama_vl = detect_local_ollama_vision(settings);
    let Some((provider, model)) = providers::select_vision_provider(
        &settings.ai_provider,
        &settings.ai_model,
        has_gemini,
        settings.local_only_mode,
        ollama_vl.as_deref(),
    ) else {
        return Err(
            "No vision-capable AI model is configured. Text-only models (e.g. Groq) cannot inspect images. \
             Add a free Google AI Studio key (Gemini) in Settings, or start local Ollama with a vision model (e.g. qwen3-vl:2b)."
                .to_string(),
        );
    };

    if providers::is_on_cooldown(provider) {
        return Err(format!("{provider} is cooling down after a recent rate limit. Please wait a moment."));
    }
    let bytes = std::fs::read(image_path)
        .map_err(|e| format!("Could not read screenshot for vision: {e}"))?;
    let b64 = STANDARD.encode(&bytes);
    let vision_prompt = format!(
        "{prompt}\nIf the user wants to click a specific visible element, respond with JSON: \
         {{\"reply\":\"brief description\",\"command\":\"click_at\",\"x\":0-1000,\"y\":0-1000,\"confidence\":0.0-1.0}}"
    );

    let result = if provider == "ollama" {
        call_ollama_vision(&model, &vision_prompt, &b64, settings)
    } else {
        call_provider(provider, &vision_prompt, Some(b64), settings)
    };
    match result {
        Ok(mut plan) => {
            plan.provider_used = format!("{provider}:{model}");
            providers::record_success(provider, 350);
            Ok(plan)
        }
        Err((kind, msg)) => {
            providers::record_failure(provider, kind, msg.clone());
            Err(crate::security::redact_secrets(&msg))
        }
    }
}

fn call_ollama_vision(
    model: &str,
    prompt: &str,
    image_b64: &str,
    settings: &AppSettings,
) -> Result<AiPlan, (ProviderErrorKind, String)> {
    let base = if settings.ai_endpoint.trim().is_empty() {
        "http://127.0.0.1:11434"
    } else {
        settings.ai_endpoint.trim().trim_end_matches('/')
    };
    let url = format!("{base}/api/generate");
    let body = json!({
        "model": model,
        "prompt": prompt,
        "images": [image_b64],
        "stream": false,
        "options": { "temperature": 0.1 }
    });
    let body_str = serde_json::to_string(&body).map_err(|e| (ProviderErrorKind::InvalidRequest, e.to_string()))?;
    let (status, resp) = http::post_json_status(&url, None, &body_str, 25_000)
        .map_err(|e| classify_transport_err(&e))?;
    if status != 200 {
        let kind = ProviderErrorKind::from_http_status(status).unwrap_or(ProviderErrorKind::ServerError);
        return Err((kind, format!("Ollama vision HTTP {status}: {resp}")));
    }
    let v: serde_json::Value = serde_json::from_str(&resp)
        .map_err(|e| (ProviderErrorKind::EmptyResponse, format!("Bad Ollama vision JSON: {e}")))?;
    let text = v.get("response").and_then(|x| x.as_str()).unwrap_or("").trim();
    if text.is_empty() {
        return Err((ProviderErrorKind::EmptyResponse, "Ollama vision returned empty output.".to_string()));
    }
    Ok(parse_plan(text))
}

/// Measures real round-trip latency (ms) against the configured provider.
pub fn test_connection(settings: &AppSettings) -> Result<u128, String> {
    let start = Instant::now();
    let _ = call_provider(
        &settings.ai_provider,
        "Reply with {\"reply\":\"ok\",\"command\":\"\"}.",
        None,
        settings,
    )
    .map_err(|(_, m)| crate::security::redact_secrets(&m))?;
    Ok(start.elapsed().as_millis())
}

fn call_provider(
    provider: &str,
    prompt: &str,
    image_b64: Option<String>,
    settings: &AppSettings,
) -> Result<AiPlan, (ProviderErrorKind, String)> {
    let model = if provider == settings.ai_provider && !settings.ai_model.trim().is_empty() {
        settings.ai_model.trim().to_string()
    } else {
        providers::default_free_model(provider).to_string()
    };

    if !providers::is_free_model_allowed(provider, &model) {
        return Err((
            ProviderErrorKind::NotEligible,
            format!("Model '{model}' on '{provider}' is not on the verified free-tier allowlist."),
        ));
    }

    let max_tokens = speed_max_tokens(&settings.model_speed);
    let temp = reasoning_temperature(&settings.reasoning);
    let r_hint = reasoning_hint(&settings.reasoning);
    let custom_instructions = settings.custom_instructions.trim();
    let sys = if custom_instructions.is_empty() {
        format!("{SYSTEM_PROMPT}\nMode: {r_hint}")
    } else {
        format!("{SYSTEM_PROMPT}\nMode: {r_hint}\nUser instructions: {custom_instructions}")
    };

    let (status, resp_text) = match provider {
        "ollama" => {
            let endpoint = if settings.ai_endpoint.trim().is_empty() {
                "http://localhost:11434/api/chat"
            } else {
                settings.ai_endpoint.trim()
            };
            let body = json!({
                "model": model,
                "stream": false,
                "keep_alive": "30m",
                "format": "json",
                "options": {"temperature": temp, "num_predict": max_tokens},
                "messages": [
                    {"role": "system", "content": sys},
                    {"role": "user", "content": prompt}
                ]
            });
            http::post_json_status(endpoint, None, &body.to_string(), HARD_TIMEOUT_MS)
                .map_err(|e| classify_transport_err(&e))?
        }
        "gemini" => {
            let key = gemini_key(settings);
            if key.is_empty() {
                return Err((ProviderErrorKind::AuthFailed, "Missing Google AI Studio API key.".to_string()));
            }
            let endpoint = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
            );
            let mut parts = vec![json!({"text": prompt})];
            if let Some(b64) = image_b64 {
                parts.push(json!({"inline_data": {"mime_type": "image/png", "data": b64}}));
            }
            let mut gen_cfg = json!({
                "responseMimeType": "application/json",
                "temperature": temp,
                "maxOutputTokens": max_tokens
            });
            if let Some(budget) = gemini_thinking_budget(&model, &settings.reasoning) {
                gen_cfg["thinkingConfig"] = json!({"thinkingBudget": budget});
            }
            let body = json!({
                "systemInstruction": {"parts": [{"text": sys}]},
                "contents": [{"role": "user", "parts": parts}],
                "generationConfig": gen_cfg
            });
            http::post_json_status(&endpoint, None, &body.to_string(), HARD_TIMEOUT_MS)
                .map_err(|e| classify_transport_err(&e))?
        }
        "groq" | "openrouter" => {
            let key = if provider == "groq" { groq_key(settings) } else { settings.ai_api_key.trim() };
            if key.is_empty() {
                return Err((ProviderErrorKind::AuthFailed, format!("Missing {provider} API key.")));
            }
            let endpoint = if provider == "groq" {
                "https://api.groq.com/openai/v1/chat/completions"
            } else {
                "https://openrouter.ai/api/v1/chat/completions"
            };
            let body = json!({
                "model": model,
                "temperature": temp,
                "max_tokens": max_tokens,
                "messages": [
                    {"role": "system", "content": sys},
                    {"role": "user", "content": prompt}
                ]
            });
            http::post_json_status(endpoint, Some(key), &body.to_string(), HARD_TIMEOUT_MS)
                .map_err(|e| classify_transport_err(&e))?
        }
        _ => {
            return Err((
                ProviderErrorKind::NotEligible,
                format!("Provider '{provider}' is excluded under zero-cost policy."),
            ))
        }
    };

    if let Some(kind) = ProviderErrorKind::from_http_status(status) {
        return Err((kind, crate::security::redact_secrets(&resp_text)));
    }

    let raw_content = match provider {
        "ollama" => serde_json::from_str::<serde_json::Value>(&resp_text)
            .ok()
            .and_then(|v| v.get("message")?.get("content")?.as_str().map(|s| s.to_string()))
            .unwrap_or_default(),
        "gemini" => serde_json::from_str::<serde_json::Value>(&resp_text)
            .ok()
            .and_then(|v| v.get("candidates")?.get(0)?.get("content")?.get("parts")?.get(0)?.get("text")?.as_str().map(|s| s.to_string()))
            .unwrap_or_default(),
        _ => serde_json::from_str::<serde_json::Value>(&resp_text)
            .ok()
            .and_then(|v| v.get("choices")?.get(0)?.get("message")?.get("content")?.as_str().map(|s| s.to_string()))
            .unwrap_or_default(),
    };

    if raw_content.trim().is_empty() {
        return Err((ProviderErrorKind::EmptyResponse, "Provider returned an empty response.".to_string()));
    }
    Ok(parse_plan(&raw_content))
}

fn classify_transport_err(err: &str) -> (ProviderErrorKind, String) {
    let low = err.to_lowercase();
    let kind = if low.contains("timed out") || low.contains("timeout") {
        ProviderErrorKind::Timeout
    } else {
        ProviderErrorKind::Network
    };
    (kind, crate::security::redact_secrets(err))
}

pub fn parse_plan(raw: &str) -> AiPlan {
    let trimmed = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    if let Ok(plan) = serde_json::from_str::<AiPlan>(trimmed) {
        return AiPlan {
            reply: plan.reply.trim().to_string(),
            command: plan.command.trim().to_string(),
            x: plan.x,
            y: plan.y,
            confidence: plan.confidence,
            provider_used: plan.provider_used,
        };
    }

    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start < end {
            if let Ok(plan) = serde_json::from_str::<AiPlan>(&trimmed[start..=end]) {
                return AiPlan {
                    reply: plan.reply.trim().to_string(),
                    command: plan.command.trim().to_string(),
                    x: plan.x,
                    y: plan.y,
                    confidence: plan.confidence,
                    provider_used: plan.provider_used,
                };
            }
        }
    }

    AiPlan {
        reply: trimmed.to_string(),
        command: String::new(),
        x: None,
        y: None,
        confidence: None,
        provider_used: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_plan_and_fenced_plan() {
        let p = parse_plan(r#"{"reply":"Opening Notepad.","command":"open notepad"}"#);
        assert_eq!(p.reply, "Opening Notepad.");
        assert_eq!(p.command, "open notepad");

        let p2 = parse_plan("```json\n{\"reply\":\"Hi!\",\"command\":\"show Hi!\"}\n```");
        assert_eq!(p2.reply, "Hi!");
        assert_eq!(p2.command, "show Hi!");

        let p3 = parse_plan("Just a plain answer.");
        assert_eq!(p3.reply, "Just a plain answer.");
        assert_eq!(p3.command, "");

        let p4 = parse_plan(r#"{"reply":"Clicking button","command":"click_at","x":520,"y":340,"confidence":0.95}"#);
        assert_eq!(p4.command, "click_at");
        assert_eq!(p4.x, Some(520.0));
        assert_eq!(p4.y, Some(340.0));
        assert_eq!(p4.confidence, Some(0.95));
    }
}
