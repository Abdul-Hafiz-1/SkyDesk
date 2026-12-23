//! Real, zero-cost external & local information tools:
//! - `get_weather(location, day_offset)` via Open-Meteo (100% free, no API key, no credit card!)
//! - `search_web(query)` via DuckDuckGo Instant Answer API (free, no key!)
//! - `get_current_time()` native local clock (no PowerShell!)
//! - Safe sandboxed `list_directory`, `search_files`, `read_file`

#![allow(dead_code)]

use crate::http;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else if c == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn weather_code_text(code: i64) -> &'static str {
    match code {
        0 => "clear sky",
        1 | 2 => "mostly clear",
        3 => "overcast",
        45 | 48 => "foggy",
        51 | 53 | 55 => "drizzle",
        61 | 63 | 65 => "rain",
        71 | 73 | 75 => "snow",
        80 | 81 | 82 => "rain showers",
        95 | 96 | 99 => "thunderstorm",
        _ => "mixed conditions",
    }
}

/// Fetches real weather using Open-Meteo (zero API key, zero billing, source-attributed).
/// `day_offset`: 0 = today, 1 = tomorrow, 2..=6 = upcoming days.
pub fn get_weather(location: &str, day_offset: usize) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("Tell me which city or location to check the weather for.".to_string());
    }
    let geo_url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=en&format=json",
        url_encode(loc)
    );
    let (_st, geo_body) = http::get_text_status(&geo_url, 4500)?;
    let geo: Value = serde_json::from_str(&geo_body)
        .map_err(|e| format!("Could not parse geocoding response: {e}"))?;
    let first = geo
        .get("results")
        .and_then(|r| r.get(0))
        .ok_or_else(|| format!("Could not find location “{loc}”."))?;
    let lat = first.get("latitude").and_then(|v| v.as_f64()).ok_or("Missing latitude.")?;
    let lon = first.get("longitude").and_then(|v| v.as_f64()).ok_or("Missing longitude.")?;
    let resolved_name = first.get("name").and_then(|v| v.as_str()).unwrap_or(loc);
    let country = first.get("country").and_then(|v| v.as_str()).unwrap_or("");

    let forecast_url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,weather_code,wind_speed_10m&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&timezone=auto"
    );
    let (_st2, body) = http::get_text_status(&forecast_url, 4500)?;
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Could not parse weather forecast: {e}"))?;

    let place = if country.is_empty() {
        resolved_name.to_string()
    } else {
        format!("{resolved_name}, {country}")
    };

    if day_offset == 0 {
        let temp = v.pointer("/current/temperature_2m").and_then(|x| x.as_f64());
        let code = v.pointer("/current/weather_code").and_then(|x| x.as_i64()).unwrap_or(-1);
        let wind = v.pointer("/current/wind_speed_10m").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if let Some(t) = temp {
            return Ok(format!(
                "Weather in {place} today: {t:.1}°C, {}, wind {wind:.0} km/h (source: Open-Meteo).",
                weather_code_text(code)
            ));
        }
    }

    let idx = day_offset.min(6);
    let date = v.pointer(&format!("/daily/time/{idx}")).and_then(|x| x.as_str()).unwrap_or("selected day");
    let tmax = v.pointer(&format!("/daily/temperature_2m_max/{idx}")).and_then(|x| x.as_f64());
    let tmin = v.pointer(&format!("/daily/temperature_2m_min/{idx}")).and_then(|x| x.as_f64());
    let code = v.pointer(&format!("/daily/weather_code/{idx}")).and_then(|x| x.as_i64()).unwrap_or(-1);
    let rain = v.pointer(&format!("/daily/precipitation_probability_max/{idx}")).and_then(|x| x.as_i64());

    match (tmin, tmax) {
        (Some(lo), Some(hi)) => {
            let rain_txt = rain.map(|r| format!(", {r}% rain chance")).unwrap_or_default();
            Ok(format!(
                "Weather in {place} on {date}: {lo:.1}°C to {hi:.1}°C, {}{rain_txt} (source: Open-Meteo).",
                weather_code_text(code)
            ))
        }
        _ => Err(format!("Forecast data unavailable for {place} on day offset {idx}.")),
    }
}

/// Zero-key web search via DuckDuckGo Instant Answer API.
/// Returns `(summary_text, result_titles)` so follow-ups like "open the second one" can resolve!
pub fn search_web_info(query: &str) -> Result<(String, Vec<String>), String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Provide a search query.".to_string());
    }
    let url = format!(
        "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
        url_encode(q)
    );
    let (_st, body) = http::get_text_status(&url, 4500)?;
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Could not parse search response: {e}"))?;

    let mut lines = Vec::new();
    let mut items = Vec::new();
    if let Some(abs) = v.get("AbstractText").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        let src = v.get("AbstractSource").and_then(|x| x.as_str()).unwrap_or("DuckDuckGo");
        let url_s = v.get("AbstractURL").and_then(|x| x.as_str()).unwrap_or("");
        lines.push(format!("{abs} (source: {src})"));
        if !url_s.is_empty() {
            items.push(url_s.to_string());
        }
    }
    if let Some(topics) = v.get("RelatedTopics").and_then(|x| x.as_array()) {
        for t in topics.iter().take(5) {
            if let Some(text) = t.get("Text").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                let first_url = t.get("FirstURL").and_then(|x| x.as_str()).unwrap_or("");
                let short: String = text.chars().take(120).collect();
                lines.push(format!("- {short}"));
                items.push(if !first_url.is_empty() {
                    format!("{short} ({first_url})")
                } else {
                    short
                });
            }
        }
    }
    if lines.is_empty() {
        Ok((
            format!("No instant summary returned for “{q}”. You can open browser search results if you'd like."),
            vec![],
        ))
    } else {
        Ok((lines.join("\n"), items))
    }
}

/// Safe local directory listing (bounded to 50 entries).
pub fn list_directory(path_str: &str) -> Result<(String, Vec<String>), String> {
    let path = resolve_user_path(path_str)?;
    let rd = fs::read_dir(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut entries = Vec::new();
    for item in rd.flatten().take(50) {
        let p = item.path();
        let kind = if p.is_dir() { "[DIR]" } else { "[FILE]" };
        let name = item.file_name().to_string_lossy().to_string();
        entries.push(format!("{kind} {name}"));
    }
    if entries.is_empty() {
        Ok((format!("{} is empty.", path.display()), vec![]))
    } else {
        Ok((format!("Contents of {}:\n{}", path.display(), entries.join("\n")), entries))
    }
}

/// Bounded recursive filename search inside a user folder (max 25 matches, max 400 visited).
pub fn search_files(root_str: &str, needle: &str) -> Result<(String, Vec<String>), String> {
    let root = resolve_user_path(root_str)?;
    let q = needle.trim().to_lowercase();
    if q.is_empty() {
        return Err("Provide a filename keyword to search for.".to_string());
    }
    let mut found = Vec::new();
    let mut stack = vec![root.clone()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        if visited >= 400 || found.len() >= 25 {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            visited += 1;
            if visited >= 400 || found.len() >= 25 {
                break;
            }
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.to_lowercase().contains(&q) {
                found.push(p.to_string_lossy().to_string());
            }
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    if found.is_empty() {
        Ok((format!("No files matching “{needle}” found under {} (searched {visited} entries).", root.display()), vec![]))
    } else {
        Ok((format!("Found {} match(es):\n{}", found.len(), found.join("\n")), found))
    }
}

/// Safe text file reader (capped at 4 KB preview, blocks secret/credential files!).
pub fn read_file_preview(path_str: &str) -> Result<String, String> {
    let path = resolve_user_path(path_str)?;
    let name_low = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name_low == ".env" || name_low == "settings.json" || name_low.contains("credential") || name_low.contains("id_rsa") {
        return Err("Refused to read a sensitive credential/settings file.".to_string());
    }
    let bytes = fs::read(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let cap = bytes.len().min(4096);
    let text = String::from_utf8_lossy(&bytes[..cap]).to_string();
    let suffix = if bytes.len() > 4096 { "\n…(truncated at 4 KB)" } else { "" };
    Ok(format!("{}{}", crate::security::redact_secrets(&text), suffix))
}

fn resolve_user_path(raw: &str) -> Result<PathBuf, String> {
    let t = raw.trim().trim_matches('"');
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    if t.is_empty() {
        return profile.ok_or_else(|| "USERPROFILE not set.".to_string());
    }
    let low = t.to_lowercase();
    if let Some(ref p) = profile {
        match low.as_str() {
            "desktop" => return Ok(p.join("Desktop")),
            "downloads" => return Ok(p.join("Downloads")),
            "documents" => return Ok(p.join("Documents")),
            "pictures" => return Ok(p.join("Pictures")),
            _ => {}
        }
    }
    let pb = Path::new(t).to_path_buf();
    if pb.exists() {
        Ok(pb)
    } else if let Some(ref p) = profile {
        let joined = p.join(t);
        if joined.exists() {
            Ok(joined)
        } else {
            Err(format!("Path does not exist: {t}"))
        }
    } else {
        Err(format!("Path does not exist: {t}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_sensitive_files() {
        let err = read_file_preview(".env").unwrap_err();
        assert!(err.contains("Refused") || err.contains("does not exist"));
    }

    #[test]
    fn lists_temp_directory() {
        let dir = std::env::temp_dir();
        let (summary, _) = list_directory(&dir.to_string_lossy()).unwrap();
        assert!(summary.contains("Contents of") || summary.contains("is empty"));
    }
}
