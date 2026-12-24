//! Intelligent Adaptive UI Targeting (`AdaptiveTargetResolver`).
//!
//! Resolves natural-language UI descriptions such as:
//! - "search bar at the top"
//! - "address bar"
//! - "settings button in the sidebar"
//! - "button in the bottom-right corner"
//! - "first result"
//!
//! Strategy order:
//!   1. Browser DOM / CDP (when foreground window is a browser & CDP reachable)
//!   2. Windows UI Automation (`Name`, `AutomationId`, `ControlType`, `ClassName`, bounds)
//!   3. Visual perception fallback hint (never guesses blindly when confidence is low!).

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiCandidate {
    pub id: i64,
    pub source: String, // "uia" | "cdp"
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub automation_id: String,
    #[serde(default)]
    pub class_name: String,
    #[serde(default)]
    pub selector: String,
    pub bounds: [i32; 4], // [l, t, r, b]
    pub center: [i32; 2],
    pub enabled: bool,
    pub score: f32,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TargetResolution {
    pub ok: bool,
    pub query: String,
    pub strategy: String, // "cdp" | "uia" | "visual_fallback"
    pub handle: i64,
    pub ambiguous: bool,
    pub selected: Option<UiCandidate>,
    pub candidates: Vec<UiCandidate>,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedTargetQuery {
    pub raw: String,
    pub keywords: Vec<String>,
    pub want_roles: Vec<&'static str>,
    pub region: Option<&'static str>, // "top" | "bottom" | "left" | "right" | "top-left" | "top-right" | "bottom-left" | "bottom-right" | "sidebar"
    pub ordinal: Option<usize>,       // 0 = first, 1 = second, 2 = third
    pub is_search: bool,
    pub is_address_bar: bool,
}

pub fn parse_target_query(raw: &str) -> ParsedTargetQuery {
    let low = raw.trim().to_lowercase();
    let mut pq = ParsedTargetQuery {
        raw: raw.trim().to_string(),
        ..Default::default()
    };

    // Spatial region extraction
    if low.contains("bottom-right") || low.contains("bottom right") || low.contains("lower right") {
        pq.region = Some("bottom-right");
    } else if low.contains("bottom-left") || low.contains("bottom left") || low.contains("lower left") {
        pq.region = Some("bottom-left");
    } else if low.contains("top-right") || low.contains("top right") || low.contains("upper right") {
        pq.region = Some("top-right");
    } else if low.contains("top-left") || low.contains("top left") || low.contains("upper left") {
        pq.region = Some("top-left");
    } else if low.contains("sidebar") || low.contains("side bar") || low.contains("left panel") || low.contains("nav") {
        pq.region = Some("sidebar");
    } else if low.contains("at the top") || low.contains("top bar") || low.contains("header") || low.contains("toolbar") || low.contains(" top") {
        pq.region = Some("top");
    } else if low.contains("at the bottom") || low.contains("bottom bar") || low.contains("footer") || low.contains(" bottom") {
        pq.region = Some("bottom");
    } else if low.contains("on the left") || low.contains("left side") {
        pq.region = Some("left");
    } else if low.contains("on the right") || low.contains("right side") {
        pq.region = Some("right");
    }

    // Ordinal extraction
    if low.contains("first ") || low.starts_with("first") || low.contains("1st") {
        pq.ordinal = Some(0);
    } else if low.contains("second ") || low.contains("2nd") {
        pq.ordinal = Some(1);
    } else if low.contains("third ") || low.contains("3rd") {
        pq.ordinal = Some(2);
    }

    // Special semantic targets
    if low.contains("address bar") || low.contains("url bar") || low.contains("omnibox") || low.contains("location bar") {
        pq.is_address_bar = true;
        pq.want_roles.extend(["Edit", "ComboBox", "input", "textbox"]);
        if pq.region.is_none() {
            pq.region = Some("top");
        }
    }
    if low.contains("search bar") || low.contains("search box") || low.contains("search field") || low.contains("search input") || low == "search" {
        pq.is_search = true;
        pq.want_roles.extend(["Edit", "ComboBox", "searchbox", "input", "textbox"]);
    }
    if low.contains("button") {
        pq.want_roles.extend(["Button", "SplitButton", "ToggleButton", "button"]);
    }
    if low.contains("checkbox") || low.contains("toggle") {
        pq.want_roles.extend(["CheckBox", "ToggleButton", "checkbox"]);
    }
    if low.contains("dropdown") || low.contains("select") || low.contains("combo") {
        pq.want_roles.extend(["ComboBox", "select", "combobox"]);
    }
    if low.contains("tab") {
        pq.want_roles.extend(["TabItem", "tab"]);
    }
    if low.contains("result") || low.contains("link") {
        pq.want_roles.extend(["Hyperlink", "ListItem", "a", "link"]);
    }
    if low.contains("field") || low.contains("input") || low.contains("textbox") || low.contains("text box") {
        pq.want_roles.extend(["Edit", "ComboBox", "input", "textbox", "textarea"]);
    }

    const STOP: &[&str] = &[
        "the", "a", "an", "in", "on", "at", "of", "to", "for", "and", "or", "my",
        "top", "bottom", "left", "right", "upper", "lower", "corner", "side", "panel",
        "bar", "box", "field", "input", "button", "click", "find", "first", "second",
        "third", "1st", "2nd", "3rd", "sidebar", "header", "footer", "toolbar",
    ];
    for tok in low.split(|c: char| !c.is_ascii_alphanumeric()) {
        if tok.len() >= 2 && !STOP.contains(&tok) {
            pq.keywords.push(tok.to_string());
        }
    }
    pq
}

fn region_score(bounds: [i32; 4], win_rect: [i32; 4], region: &str) -> (f32, &'static str) {
    let ww = (win_rect[2] - win_rect[0]).max(1) as f32;
    let wh = (win_rect[3] - win_rect[1]).max(1) as f32;
    let cx = ((bounds[0] + bounds[2]) as f32 / 2.0 - win_rect[0] as f32) / ww;
    let cy = ((bounds[1] + bounds[3]) as f32 / 2.0 - win_rect[1] as f32) / wh;
    let hit = match region {
        "top" => cy <= 0.25,
        "bottom" => cy >= 0.72,
        "left" | "sidebar" => cx <= 0.30,
        "right" => cx >= 0.70,
        "top-left" => cx <= 0.40 && cy <= 0.35,
        "top-right" => cx >= 0.60 && cy <= 0.35,
        "bottom-left" => cx <= 0.40 && cy >= 0.65,
        "bottom-right" => cx >= 0.60 && cy >= 0.65,
        _ => false,
    };
    if hit { (0.28, "region_match") } else { (-0.12, "region_mismatch") }
}

/// Scores a list of UIA elements parsed from `uia_bridge.py::snapshot()` JSON.
pub fn score_uia_elements(query: &str, uia_json: &serde_json::Value) -> TargetResolution {
    let pq = parse_target_query(query);
    let handle = uia_json.get("handle").and_then(|v| v.as_i64()).unwrap_or(0);
    let els = match uia_json.get("elements").and_then(|v| v.as_array()) {
        Some(a) => a,
        None => {
            return TargetResolution {
                ok: false,
                query: query.to_string(),
                strategy: "visual_fallback".into(),
                handle,
                ambiguous: false,
                selected: None,
                candidates: Vec::new(),
                reason: "No UIA elements available; use visual perception fallback.".into(),
            };
        }
    };

    // Infer window bounding box from element union when explicit bounds aren't provided.
    let mut win_rect = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for e in els {
        if let Some(b) = e.get("bounds").and_then(|v| v.as_array()) {
            if b.len() == 4 {
                win_rect[0] = win_rect[0].min(b[0].as_i64().unwrap_or(0) as i32);
                win_rect[1] = win_rect[1].min(b[1].as_i64().unwrap_or(0) as i32);
                win_rect[2] = win_rect[2].max(b[2].as_i64().unwrap_or(0) as i32);
                win_rect[3] = win_rect[3].max(b[3].as_i64().unwrap_or(0) as i32);
            }
        }
    }
    if win_rect[0] == i32::MAX {
        win_rect = [0, 0, 1920, 1080];
    }

    let mut cands: Vec<UiCandidate> = Vec::new();
    for e in els {
        let id = e.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let name = e.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let role = e.get("role").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let auto_id = e.get("automation_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let cls = e.get("class_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let enabled = e.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let b_arr = e.get("bounds").and_then(|v| v.as_array());
        let bounds = if let Some(b) = b_arr.filter(|x| x.len() == 4) {
            [
                b[0].as_i64().unwrap_or(0) as i32,
                b[1].as_i64().unwrap_or(0) as i32,
                b[2].as_i64().unwrap_or(0) as i32,
                b[3].as_i64().unwrap_or(0) as i32,
            ]
        } else {
            [0, 0, 0, 0]
        };
        let center = [(bounds[0] + bounds[2]) / 2, (bounds[1] + bounds[3]) / 2];

        let hay = format!("{} {} {}", name, auto_id, cls).to_lowercase();
        let mut score = 0.0f32;
        let mut reasons = Vec::new();

        // Role match
        if !pq.want_roles.is_empty() && pq.want_roles.iter().any(|r| role.eq_ignore_ascii_case(r)) {
            score += 0.30;
            reasons.push("role");
        }

        // Address bar heuristics
        if pq.is_address_bar
            && (hay.contains("address") || hay.contains("omnibox") || hay.contains("url") || hay.contains("location"))
        {
            score += 0.55;
            reasons.push("address_bar");
        }

        // Search box heuristics (even when unlabeled!)
        if pq.is_search && (hay.contains("search") || hay.contains("find") || hay.contains("query")) {
            score += 0.48;
            reasons.push("search");
        } else if pq.is_search && (role == "Edit" || role == "ComboBox") && name.is_empty() {
            score += 0.22;
            reasons.push("unlabeled_edit");
        }

        // Keyword hits
        let mut kw_hits = 0usize;
        for kw in &pq.keywords {
            if hay.contains(kw.as_str()) {
                kw_hits += 1;
            }
        }
        if !pq.keywords.is_empty() && kw_hits > 0 {
            score += 0.50 * (kw_hits as f32 / pq.keywords.len() as f32);
            reasons.push("keyword");
        }

        // Spatial region match
        if let Some(reg) = pq.region {
            let (rs, rtag) = region_score(bounds, win_rect, reg);
            score += rs;
            if rs > 0.0 {
                reasons.push(rtag);
            }
        }

        if enabled && score > 0.0 {
            score += 0.05;
        }
        if score >= 0.32 {
            cands.push(UiCandidate {
                id,
                source: "uia".into(),
                name,
                role,
                automation_id: auto_id,
                class_name: cls,
                selector: String::new(),
                bounds,
                center,
                enabled,
                score: (score.min(1.0) * 100.0).round() / 100.0,
                reason: reasons.join("+"),
            });
        }
    }

    // Sort by score descending; for ordinal queries ("first result"), sort top-to-bottom within tied/high candidates.
    cands.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.bounds[1].cmp(&b.bounds[1]))
            .then_with(|| a.bounds[0].cmp(&b.bounds[0]))
    });

    if let Some(ord) = pq.ordinal {
        if cands.len() > ord {
            // Re-order the top matching pool visually top-to-bottom, left-to-right.
            let threshold = (cands[0].score - 0.15).max(0.32);
            let mut pool: Vec<UiCandidate> = cands.into_iter().filter(|c| c.score >= threshold).collect();
            pool.sort_by(|a, b| a.bounds[1].cmp(&b.bounds[1]).then_with(|| a.bounds[0].cmp(&b.bounds[0])));
            cands = pool;
            if let Some(picked) = cands.get(ord).cloned() {
                return TargetResolution {
                    ok: true,
                    query: query.to_string(),
                    strategy: "uia".into(),
                    handle,
                    ambiguous: false,
                    selected: Some(picked),
                    candidates: cands,
                    reason: format!("ordinal #{ord} selected in visual reading order"),
                };
            }
        }
    }

    cands.truncate(6);
    if cands.is_empty() {
        return TargetResolution {
            ok: false,
            query: query.to_string(),
            strategy: "visual_fallback".into(),
            handle,
            ambiguous: false,
            selected: None,
            candidates: Vec::new(),
            reason: "No confident UIA control matched; try browser_find_element or visual perception fallback.".into(),
        };
    }

    let top = cands[0].clone();
    let gap = cands.get(1).map(|r| top.score - r.score).unwrap_or(1.0);
    let ambiguous = cands.len() > 1 && top.score < 0.85 && gap < 0.08;
    TargetResolution {
        ok: !ambiguous,
        query: query.to_string(),
        strategy: "uia".into(),
        handle,
        ambiguous,
        selected: if ambiguous { None } else { Some(top.clone()) },
        candidates: cands,
        reason: if ambiguous {
            "Multiple UIA controls matched closely; disambiguate or inspect visually.".into()
        } else {
            format!("matched via UIA ({})", top.reason)
        },
    }
}

/// Live adaptive target lookup: CDP browser DOM first (when active window is a browser),
/// then persistent Windows UIA (`uia_snapshot`), else honest `visual_fallback`.
pub fn resolve_live_target(query: &str) -> TargetResolution {
    let fg_title = crate::win::foreground_window_title();
    let app_kind = crate::agent::capabilities::classify_app(&fg_title);

    // Tier 1: Browser CDP for web-content targets (skip chrome address bar, which is native UIA).
    let pq = parse_target_query(query);
    if app_kind == crate::agent::capabilities::AppKind::Browser && !pq.is_address_bar {
        if let Ok(v) = crate::browser::find_element(query) {
            if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                let sel = v.get("selector").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let name = v.get("text").or_else(|| v.get("name")).and_then(|x| x.as_str()).unwrap_or("").to_string();
                let role = v.get("role").or_else(|| v.get("tag")).and_then(|x| x.as_str()).unwrap_or("").to_string();
                let rect = v.get("rect");
                let l = rect.and_then(|r| r.get("x").or_else(|| r.get("left"))).and_then(|x| x.as_f64()).unwrap_or(0.0) as i32;
                let t = rect.and_then(|r| r.get("y").or_else(|| r.get("top"))).and_then(|x| x.as_f64()).unwrap_or(0.0) as i32;
                let w = rect.and_then(|r| r.get("width")).and_then(|x| x.as_f64()).unwrap_or(0.0) as i32;
                let h = rect.and_then(|r| r.get("height")).and_then(|x| x.as_f64()).unwrap_or(0.0) as i32;
                let cand = UiCandidate {
                    id: 0,
                    source: "cdp".into(),
                    name,
                    role,
                    automation_id: String::new(),
                    class_name: String::new(),
                    selector: sel,
                    bounds: [l, t, l + w, t + h],
                    center: [l + w / 2, t + h / 2],
                    enabled: true,
                    score: 0.90,
                    reason: "cdp_dom_match".into(),
                };
                return TargetResolution {
                    ok: true,
                    query: query.to_string(),
                    strategy: "cdp".into(),
                    handle: 0,
                    ambiguous: false,
                    selected: Some(cand.clone()),
                    candidates: vec![cand],
                    reason: "matched via browser DOM/CDP".into(),
                };
            }
        }
    }

    // Tier 2: Windows UI Automation
    if let Ok(raw) = crate::uia_worker::snapshot(80) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            let res = score_uia_elements(query, &val);
            if res.ok || res.ambiguous {
                return res;
            }
        }
    }

    // Tier 3: Honest visual fallback
    TargetResolution {
        ok: false,
        query: query.to_string(),
        strategy: "visual_fallback".into(),
        handle: 0,
        ambiguous: false,
        selected: None,
        candidates: Vec::new(),
        reason: "Neither CDP nor UIA found a confident match; fall back to visual perception.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_descriptive_targets_by_role_region_and_ordinal() {
        let snap = json!({
            "handle": 4242,
            "elements": [
                { "id": 1, "name": "Address and search bar", "role": "Edit", "automation_id": "view_1012", "class_name": "OmniboxViewViews", "bounds": [160, 48, 1200, 82], "enabled": true },
                { "id": 2, "name": "", "role": "Edit", "automation_id": "SearchInput", "class_name": "TextBox", "bounds": [400, 120, 900, 156], "enabled": true },
                { "id": 3, "name": "Settings", "role": "Button", "automation_id": "nav_settings", "class_name": "Button", "bounds": [16, 400, 180, 440], "enabled": true },
                { "id": 4, "name": "Settings", "role": "Button", "automation_id": "top_settings", "class_name": "Button", "bounds": [1720, 40, 1800, 80], "enabled": true },
                { "id": 5, "name": "Apply", "role": "Button", "automation_id": "btn_apply", "class_name": "Button", "bounds": [1700, 940, 1860, 990], "enabled": true },
                { "id": 6, "name": "Result Alpha", "role": "Hyperlink", "bounds": [300, 260, 800, 290], "enabled": true },
                { "id": 7, "name": "Result Beta", "role": "Hyperlink", "bounds": [300, 320, 800, 350], "enabled": true },
                { "id": 8, "name": "Cancel", "role": "Button", "bounds": [1520, 940, 1680, 990], "enabled": true }
            ]
        });

        let r_addr = score_uia_elements("address bar", &snap);
        assert!(r_addr.ok && r_addr.selected.as_ref().unwrap().id == 1);

        let r_search = score_uia_elements("search bar at the top", &snap);
        assert!(r_search.ok && (r_search.selected.as_ref().unwrap().id == 1 || r_search.selected.as_ref().unwrap().id == 2));

        let r_sidebar = score_uia_elements("settings button in the sidebar", &snap);
        assert!(r_sidebar.ok && r_sidebar.selected.as_ref().unwrap().id == 3, "got {:?}", r_sidebar.selected);

        let r_br = score_uia_elements("Apply button in the bottom-right", &snap);
        assert!(r_br.ok && r_br.selected.as_ref().unwrap().id == 5);

        let r_first = score_uia_elements("first result", &snap);
        assert!(r_first.ok && r_first.selected.as_ref().unwrap().id == 6, "got {:?}", r_first.selected);
    }
}
