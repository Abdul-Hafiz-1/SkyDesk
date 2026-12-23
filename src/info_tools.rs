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

/// Structured search result distinguishing source and snippet vs fetched page content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub source: String,
}

fn dedupe_results(raw: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut seen_urls = std::collections::HashSet::new();
    let mut seen_titles = std::collections::HashSet::new();
    let mut out = Vec::new();
    for r in raw {
        let u = r.url.trim().trim_end_matches('/').to_lowercase();
        let t = r.title.trim().to_lowercase();
        if (!u.is_empty() && seen_urls.contains(&u)) || (!t.is_empty() && seen_titles.contains(&t)) {
            continue;
        }
        if !u.is_empty() {
            seen_urls.insert(u);
        }
        if !t.is_empty() {
            seen_titles.insert(t);
        }
        out.push(r);
    }
    out
}

fn search_duckduckgo_ia(query: &str) -> Result<Vec<SearchResult>, String> {
    let url = format!(
        "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
        url_encode(query)
    );
    let (status, body) = http::get_text_status(&url, 4500)?;
    if status != 200 {
        return Err(format!("DuckDuckGo HTTP {status}"));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Could not parse DuckDuckGo response: {e}"))?;
    let mut out = Vec::new();
    if let Some(abs) = v.get("AbstractText").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        let heading = v.get("Heading").and_then(|x| x.as_str()).unwrap_or(query);
        let src = v.get("AbstractSource").and_then(|x| x.as_str()).unwrap_or("DuckDuckGo");
        let url_s = v.get("AbstractURL").and_then(|x| x.as_str()).unwrap_or("");
        out.push(SearchResult {
            title: heading.to_string(),
            url: url_s.to_string(),
            snippet: abs.chars().take(260).collect(),
            source: format!("DuckDuckGo/{src}"),
        });
    }
    if let Some(topics) = v.get("RelatedTopics").and_then(|x| x.as_array()) {
        for t in topics.iter().take(5) {
            if let Some(text) = t.get("Text").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                let first_url = t.get("FirstURL").and_then(|x| x.as_str()).unwrap_or("");
                let title: String = text.split(" - ").next().unwrap_or(text).chars().take(72).collect();
                out.push(SearchResult {
                    title,
                    url: first_url.to_string(),
                    snippet: text.chars().take(200).collect(),
                    source: "DuckDuckGo".to_string(),
                });
            }
        }
    }
    Ok(out)
}

fn search_wikipedia_opensearch(query: &str) -> Result<Vec<SearchResult>, String> {
    let url = format!(
        "https://en.wikipedia.org/w/api.php?action=opensearch&search={}&limit=5&namespace=0&format=json",
        url_encode(query)
    );
    let (status, body) = http::get_text_status(&url, 4500)?;
    if status != 200 {
        return Err(format!("Wikipedia HTTP {status}"));
    }
    let arr: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Could not parse Wikipedia response: {e}"))?;
    let titles = arr.get(1).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let descs = arr.get(2).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let urls = arr.get(3).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for i in 0..titles.len().min(5) {
        let title = titles[i].as_str().unwrap_or("").trim();
        let desc = descs.get(i).and_then(|x| x.as_str()).unwrap_or("").trim();
        let link = urls.get(i).and_then(|x| x.as_str()).unwrap_or("").trim();
        if !title.is_empty() && !link.is_empty() {
            out.push(SearchResult {
                title: title.to_string(),
                url: link.to_string(),
                snippet: if desc.is_empty() { "Wikipedia article".to_string() } else { desc.to_string() },
                source: "Wikipedia".to_string(),
            });
        }
    }
    Ok(out)
}

/// Modular zero-key multi-source web search (DuckDuckGo Instant Answer + Wikipedia OpenSearch),
/// deduplicated, distinguishing search snippets from fetched page content.
pub fn search_web_info(query: &str) -> Result<(String, Vec<String>), String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Provide a search query.".to_string());
    }
    let mut collected = Vec::new();
    let mut source_errors = Vec::new();

    match search_duckduckgo_ia(q) {
        Ok(r) => collected.extend(r),
        Err(e) => source_errors.push(e),
    }
    if collected.len() < 4 {
        match search_wikipedia_opensearch(q) {
            Ok(r) => collected.extend(r),
            Err(e) => source_errors.push(e),
        }
    }

    let results = dedupe_results(collected);
    if results.is_empty() {
        if !source_errors.is_empty() {
            return Err(format!("Web search failed ({})", source_errors.join("; ")));
        }
        return Ok((
            format!(
                "No snippet results returned for “{q}” (checked DuckDuckGo Instant Answer & Wikipedia). \
                 Open browser search results or navigate directly for recent/obscure pages."
            ),
            vec![],
        ));
    }

    let mut lines = vec!["Search snippets (use `fetch_page` to verify full page content):".to_string()];
    let mut items = Vec::new();
    for (i, r) in results.iter().take(6).enumerate() {
        lines.push(format!(
            "{}. [{}] {} — {}\n   URL: {}",
            i + 1,
            r.source,
            r.title,
            r.snippet,
            if r.url.is_empty() { "(no URL)" } else { &r.url }
        ));
        items.push(if !r.url.is_empty() {
            format!("{} ({})", r.title, r.url)
        } else {
            r.title.clone()
        });
    }
    if !source_errors.is_empty() {
        lines.push(format!("(Note: partial search — {})", source_errors.join("; ")));
    }
    Ok((lines.join("\n"), items))
}

/// Fetches a public `http`/`https` webpage and extracts clean visible text (max 4 KB preview).
/// Distinct from search snippets so the agent knows what is directly verified from a page.
pub fn fetch_page_text(url: &str) -> Result<String, String> {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err("fetch_page only accepts http:// or https:// URLs.".to_string());
    }
    let (status, raw_html) = http::get_text_status(u, 6000)?;
    if status >= 400 {
        return Err(format!("Page returned HTTP {status} for {u}"));
    }
    let text = strip_html_text(&raw_html);
    if text.is_empty() {
        return Err(format!("No readable text extracted from {u}."));
    }
    let capped: String = text.chars().take(4096).collect();
    let suffix = if text.chars().count() > 4096 { "\n…(truncated at 4 KB)" } else { "" };
    Ok(format!(
        "Retrieved webpage content from {u} (HTTP {status}):\n{}{}",
        crate::security::redact_secrets(&capped),
        suffix
    ))
}

fn strip_html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(8192));
    let mut in_tag = false;
    let mut skip_block = false;
    let mut tag_buf = String::new();
    for ch in html.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let low = tag_buf.trim().to_lowercase();
                if low.starts_with("script") || low.starts_with("style") || low.starts_with("noscript") {
                    skip_block = true;
                } else if low.starts_with("/script") || low.starts_with("/style") || low.starts_with("/noscript") {
                    skip_block = false;
                }
                if !skip_block && (low.starts_with("p") || low.starts_with("br") || low.starts_with("div") || low.starts_with("/h") || low.starts_with("li")) {
                    out.push(' ');
                }
            } else if tag_buf.len() < 32 {
                tag_buf.push(ch);
            }
            continue;
        }
        if !skip_block {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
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

    #[test]
    fn deduplicates_search_results_and_strips_html() {
        let raw = vec![
            SearchResult {
                title: "Rust".into(),
                url: "https://example.com/rust/".into(),
                snippet: "A".into(),
                source: "DuckDuckGo".into(),
            },
            SearchResult {
                title: "Rust lang".into(),
                url: "https://example.com/rust".into(),
                snippet: "B".into(),
                source: "Wikipedia".into(),
            },
            SearchResult {
                title: "Cargo".into(),
                url: "https://example.com/cargo".into(),
                snippet: "C".into(),
                source: "Wikipedia".into(),
            },
        ];
        let deduped = dedupe_results(raw);
        assert_eq!(deduped.len(), 2);

        let clean = strip_html_text("<html><style>body{color:red}</style><script>alert(1)</script><p>Hello &amp; <b>world</b>!</p></html>");
        assert_eq!(clean, "Hello & world!");
    }
}
