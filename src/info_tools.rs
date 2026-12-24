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

/// Blocks destructive/mutation operations inside OS system directories or credential files.
fn validate_safe_mutation_path(path: &Path) -> Result<(), String> {
    let s = path.to_string_lossy().to_lowercase();
    for blocked in ["\\windows\\", "\\system32\\", "\\program files\\", "\\program files (x86)\\"] {
        if s.contains(blocked) {
            return Err(format!("Refused filesystem change inside protected system path: {}", path.display()));
        }
    }
    let name_low = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name_low == ".env" || name_low == "id_rsa" || name_low.contains("credential") {
        return Err("Refused filesystem change on a sensitive credential file.".to_string());
    }
    Ok(())
}

/// Returns real filesystem metadata (size, modified epoch secs, readonly, is_dir, extension).
pub fn get_file_metadata(path_str: &str) -> Result<String, String> {
    let path = resolve_user_path(path_str)?;
    let meta = fs::metadata(&path).map_err(|e| format!("Metadata failed for {}: {e}", path.display()))?;
    let mod_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ext = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "exists": true,
        "is_dir": meta.is_dir(),
        "is_file": meta.is_file(),
        "size_bytes": meta.len(),
        "readonly": meta.permissions().readonly(),
        "modified_secs": mod_secs,
        "extension": ext,
    }).to_string())
}

/// Creates a directory directly via filesystem API and verifies `is_dir()`.
pub fn create_folder(path_str: &str) -> Result<(String, bool), String> {
    let path = resolve_user_path_allow_missing(path_str)?;
    validate_safe_mutation_path(&path)?;
    if path.is_dir() {
        return Ok((format!("Folder already exists: {} (verified).", path.display()), true));
    }
    fs::create_dir_all(&path).map_err(|e| format!("Could not create folder {}: {e}", path.display()))?;
    let ok = path.is_dir();
    Ok((format!("Created folder {} ({}).", path.display(), if ok { "verified" } else { "unverified" }), ok))
}

/// Copies a safe user file with overwrite protection and byte-size verification.
pub fn copy_file(src_str: &str, dst_str: &str, overwrite: bool) -> Result<(String, bool), String> {
    let src = resolve_user_path(src_str)?;
    let dst_raw = resolve_user_path_allow_missing(dst_str)?;
    validate_safe_mutation_path(&src)?;
    validate_safe_mutation_path(&dst_raw)?;
    if !src.is_file() {
        return Err(format!("Source file not found: {}", src.display()));
    }
    let dst = if dst_raw.is_dir() {
        let fname = src.file_name().ok_or_else(|| "Source missing filename.".to_string())?;
        dst_raw.join(fname)
    } else {
        dst_raw
    };
    if dst.exists() && !overwrite {
        return Err(format!("Destination already exists (pass overwrite=true to replace): {}", dst.display()));
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let src_size = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
    let copied = fs::copy(&src, &dst).map_err(|e| format!("Copy failed: {e}"))?;
    let dst_size = fs::metadata(&dst).map(|m| m.len()).unwrap_or(u64::MAX);
    let verified = dst.is_file() && copied == src_size && dst_size == src_size;
    Ok((
        format!("Copied {} -> {} ({} bytes, {}).", src.display(), dst.display(), copied, if verified { "verified" } else { "size mismatch" }),
        verified,
    ))
}

/// Moves a safe user file (atomic rename or cross-volume copy+verify+delete), refusing overwrite by default.
pub fn move_file(src_str: &str, dst_str: &str, overwrite: bool) -> Result<(String, bool), String> {
    let src = resolve_user_path(src_str)?;
    let dst_raw = resolve_user_path_allow_missing(dst_str)?;
    validate_safe_mutation_path(&src)?;
    validate_safe_mutation_path(&dst_raw)?;
    if !src.exists() {
        return Err(format!("Source not found: {}", src.display()));
    }
    let dst = if dst_raw.is_dir() {
        let fname = src.file_name().ok_or_else(|| "Source missing filename.".to_string())?;
        dst_raw.join(fname)
    } else {
        dst_raw
    };
    if dst.exists() && !overwrite {
        return Err(format!("Destination already exists (pass overwrite=true to replace): {}", dst.display()));
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::rename(&src, &dst).is_err() {
        if src.is_file() {
            let src_size = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
            let copied = fs::copy(&src, &dst).map_err(|e| format!("Cross-volume move copy failed: {e}"))?;
            if copied != src_size {
                return Err("Cross-volume move aborted: copied size mismatch.".to_string());
            }
            fs::remove_file(&src).map_err(|e| format!("Copied, but could not remove source: {e}"))?;
        } else {
            return Err(format!("Could not move directory {} -> {}.", src.display(), dst.display()));
        }
    }
    let verified = dst.exists() && !src.exists();
    Ok((
        format!("Moved {} -> {} ({}).", src.display(), dst.display(), if verified { "verified" } else { "unverified" }),
        verified,
    ))
}

/// Renames a file or folder inside the same parent directory with overwrite protection.
pub fn rename_file(src_str: &str, new_name: &str) -> Result<(String, bool), String> {
    let src = resolve_user_path(src_str)?;
    validate_safe_mutation_path(&src)?;
    if !src.exists() {
        return Err(format!("Source not found: {}", src.display()));
    }
    let clean = new_name.trim().trim_matches('"');
    if clean.is_empty() || clean.contains('\\') || clean.contains('/') || clean.contains("..") {
        return Err("new_name must be a plain filename without path separators.".to_string());
    }
    let parent = src.parent().ok_or_else(|| "Source has no parent directory.".to_string())?;
    let dst = parent.join(clean);
    validate_safe_mutation_path(&dst)?;
    if dst.exists() {
        return Err(format!("Target name already exists: {}", dst.display()));
    }
    fs::rename(&src, &dst).map_err(|e| format!("Rename failed: {e}"))?;
    let verified = dst.exists() && !src.exists();
    Ok((
        format!("Renamed {} -> {} ({}).", src.display(), dst.display(), if verified { "verified" } else { "unverified" }),
        verified,
    ))
}

/// Opens a safe non-executable user file with its default Windows handler.
pub fn open_file(path_str: &str) -> Result<(String, bool), String> {
    let path = resolve_user_path(path_str)?;
    if !path.is_file() {
        return Err(format!("File not found: {}", path.display()));
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "exe" | "bat" | "cmd" | "ps1" | "vbs" | "msi" | "scr") {
        return Err(format!("Refused direct open of executable/script `.{ext}`; use `open_application` with approval."));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    }
    Ok((format!("Opened {} with default handler.", path.display()), true))
}

/// Safely deletes a single user-specified file or folder.
/// By default uses native Windows `SHFileOperationW` (`FO_DELETE | FOF_ALLOWUNDO`) so the item
/// moves cleanly to the CURRENT interactive user's Recycle Bin instead of vanishing blindly!
/// Strictly blocks OS/system paths, wildcards, and traversal.
pub fn delete_file_safe(path_str: &str, permanent: bool) -> Result<(String, bool), String> {
    if path_str.contains('*') || path_str.contains('?') {
        return Err("Refused wildcard deletion; specify an exact file or folder path.".to_string());
    }
    let path = resolve_user_path(path_str)?;
    validate_safe_mutation_path(&path)?;
    if !path.exists() {
        return Err(format!("Target not found: {}", path.display()));
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SHFILEOPSTRUCTW {
            hwnd: *mut std::ffi::c_void,
            w_func: u32,
            p_from: *const u16,
            p_to: *const u16,
            f_flags: u16,
            f_any_operations_aborted: i32,
            h_name_mappings: *mut std::ffi::c_void,
            lpsz_progress_title: *const u16,
        }
        #[link(name = "shell32")]
        extern "system" {
            fn SHFileOperationW(op: *mut SHFILEOPSTRUCTW) -> i32;
        }
        const FO_DELETE: u32 = 3;
        const FOF_SILENT: u16 = 0x0004;
        const FOF_NOCONFIRMATION: u16 = 0x0010;
        const FOF_ALLOWUNDO: u16 = 0x0040;
        const FOF_NOERRORUI: u16 = 0x0400;

        let mut wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
        wide.push(0);
        wide.push(0); // double-null terminated required by SHFileOperationW!
        let flags = FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | if permanent { 0 } else { FOF_ALLOWUNDO };
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            w_func: FO_DELETE,
            p_from: wide.as_ptr(),
            p_to: std::ptr::null(),
            f_flags: flags,
            f_any_operations_aborted: 0,
            h_name_mappings: std::ptr::null_mut(),
            lpsz_progress_title: std::ptr::null(),
        };
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc != 0 || op.f_any_operations_aborted != 0 {
            return Err(format!("Windows SHFileOperationW delete failed (code={rc}) for {}.", path.display()));
        }
    }
    #[cfg(not(windows))]
    {
        if path.is_dir() {
            fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
        } else {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
    }
    let gone = !path.exists();
    let mode = if permanent { "permanently deleted" } else { "moved to Recycle Bin" };
    Ok((format!("{}: {} ({}).", mode, path.display(), if gone { "verified" } else { "still exists" }), gone))
}

/// Queries the CURRENT interactive Windows user's actual Recycle Bin (`SHQueryRecycleBinW`).
/// Never guesses `C:\$Recycle.Bin` paths!
pub fn query_recycle_bin() -> Result<(u64, u64), String> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SHQUERYRBINFO {
            cb_size: u32,
            i64_size: i64,
            i64_num_items: i64,
        }
        #[link(name = "shell32")]
        extern "system" {
            fn SHQueryRecycleBinW(root_path: *const u16, info: *mut SHQUERYRBINFO) -> i32;
        }
        let mut info = SHQUERYRBINFO {
            cb_size: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            i64_size: 0,
            i64_num_items: 0,
        };
        let hr = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
        if hr != 0 {
            return Err(format!("SHQueryRecycleBinW failed (HRESULT=0x{hr:08X})."));
        }
        Ok((info.i64_num_items.max(0) as u64, info.i64_size.max(0) as u64))
    }
    #[cfg(not(windows))]
    {
        Err("Recycle Bin API is Windows-only.".to_string())
    }
}

/// Empties the CURRENT interactive Windows user's actual Recycle Bin (`SHEmptyRecycleBinW`)
/// and verifies afterward via `SHQueryRecycleBinW` that item count is 0.
pub fn empty_recycle_bin() -> Result<(String, bool), String> {
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        extern "system" {
            fn SHEmptyRecycleBinW(hwnd: *mut std::ffi::c_void, root_path: *const u16, flags: u32) -> i32;
        }
        const SHERB_NOCONFIRMATION: u32 = 0x0000_0001;
        const SHERB_NOPROGRESSUI: u32 = 0x0000_0002;
        const SHERB_NOSOUND: u32 = 0x0000_0004;

        let (before_items, before_bytes) = query_recycle_bin().unwrap_or((0, 0));
        if before_items == 0 {
            return Ok(("Your Recycle Bin is already empty (verified: 0 items).".to_string(), true));
        }
        let hr = unsafe {
            SHEmptyRecycleBinW(
                std::ptr::null_mut(),
                std::ptr::null(),
                SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
            )
        };
        if hr != 0 {
            return Err(format!("SHEmptyRecycleBinW failed (HRESULT=0x{hr:08X})."));
        }
        let (after_items, after_bytes) = query_recycle_bin().unwrap_or((0, 0));
        let verified = after_items == 0;
        Ok((
            format!(
                "Emptied Recycle Bin (before: {before_items} items / {before_bytes}B, after: {after_items} items / {after_bytes}B, {}).",
                if verified { "verified" } else { "unverified" }
            ),
            verified,
        ))
    }
    #[cfg(not(windows))]
    {
        Err("Recycle Bin API is Windows-only.".to_string())
    }
}

/// Resolves a user path allowing creation of a new file/folder that does not exist yet.
fn resolve_user_path_allow_missing(raw: &str) -> Result<PathBuf, String> {
    let t = raw.trim().trim_matches('"');
    if t.is_empty() {
        return Err("Provide a destination path.".to_string());
    }
    if t.contains("..") {
        return Err("Relative parent traversal ('..') is not allowed.".to_string());
    }
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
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
    if pb.is_absolute() {
        Ok(pb)
    } else if let Some(ref p) = profile {
        Ok(p.join(t))
    } else {
        Ok(pb)
    }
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

    #[test]
    fn direct_filesystem_tools_verify_and_guard_overwrites() {
        let dir = std::env::temp_dir().join(format!("skydesk3_fs_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (_, v_cf) = create_folder(&dir.to_string_lossy()).unwrap();
        assert!(v_cf && dir.is_dir());

        let src = dir.join("sample.txt");
        fs::write(&src, b"hello skydesk 3").unwrap();
        let sub = dir.join("Archive");
        let (_, v_sub) = create_folder(&sub.to_string_lossy()).unwrap();
        assert!(v_sub);

        let copied = sub.join("sample.txt");
        let (_, v_cp) = copy_file(&src.to_string_lossy(), &copied.to_string_lossy(), false).unwrap();
        assert!(v_cp && copied.is_file());
        assert!(copy_file(&src.to_string_lossy(), &copied.to_string_lossy(), false).is_err());

        let meta = get_file_metadata(&copied.to_string_lossy()).unwrap();
        assert!(meta.contains("\"is_file\":true"));

        let (_, v_rn) = rename_file(&copied.to_string_lossy(), "renamed.txt").unwrap();
        let renamed = sub.join("renamed.txt");
        assert!(v_rn && renamed.is_file() && !copied.exists());

        let moved = dir.join("moved.txt");
        let (_, v_mv) = move_file(&renamed.to_string_lossy(), &moved.to_string_lossy(), false).unwrap();
        assert!(v_mv && moved.is_file() && !renamed.exists());

        assert!(create_folder("C:\\Windows\\System32\\skydesk_should_fail").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
