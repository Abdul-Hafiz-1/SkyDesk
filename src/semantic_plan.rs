//! Goal-Driven Semantic Action Planner & Collateral-Change Policy.
//!
//! Ensures SkyDesk understands the user's *intended outcome* instead of reacting blindly
//! to isolated keywords (e.g. "Turn my PC to light mode" MUST change the Windows color-mode
//! setting under `ms-settings:colors`, NEVER change the wallpaper, accent color, or theme!).

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticPlan {
    pub requested_outcome: String,
    pub target_component: String,
    pub allowed_scope: String,
    pub forbidden_collateral: Vec<String>,
    pub navigation_uri: Option<String>,
    pub navigation_hint: String,
    pub preferred_method: String,
    pub verification_postcondition: String,
    pub ambiguous_clarification: Option<String>,
}

/// Evaluates an instruction semantically BEFORE acting, identifying the smallest safe
/// operation that achieves the exact intended outcome without collateral changes.
pub fn analyze_intent(instruction: &str) -> Option<SemanticPlan> {
    let low = instruction.trim().to_lowercase();
    if low.is_empty() {
        return None;
    }

    // Windows Light / Dark color mode (MUST NOT touch wallpaper, accent color, or theme!)
    let wants_light = low.contains("light mode") || low.contains("light theme");
    let wants_dark = low.contains("dark mode") || low.contains("dark theme");
    if (wants_light || wants_dark)
        && !low.contains("skydesk")
        && !low.contains("app settings")
        && !low.contains("wallpaper")
    {
        let mode = if wants_light { "Light" } else { "Dark" };
        return Some(SemanticPlan {
            requested_outcome: format!("Windows color mode set to {mode}"),
            target_component: "Windows Settings -> Personalization -> Colors".into(),
            allowed_scope: "app/system color mode dropdown ONLY".into(),
            forbidden_collateral: vec![
                "desktop wallpaper / background".into(),
                "accent color".into(),
                "Windows theme preset bundle".into(),
                "contrast themes".into(),
            ],
            navigation_uri: Some("ms-settings:colors".into()),
            navigation_hint: format!(
                "Open ms-settings:colors (Personalization -> Colors), locate 'Choose your mode' combobox, select '{mode}' via UIA (do NOT change wallpaper, background, accent color, or theme preset)."
            ),
            preferred_method: "windows_uia".into(),
            verification_postcondition: format!("'Choose your mode' control reports '{mode}' (verified readback)."),
            ambiguous_clarification: None,
        });
    }

    // Wallpaper / Desktop background
    if low.contains("wallpaper") || low.contains("desktop background") {
        return Some(SemanticPlan {
            requested_outcome: "Desktop background image updated".into(),
            target_component: "Windows Settings -> Personalization -> Background".into(),
            allowed_scope: "desktop background setting ONLY".into(),
            forbidden_collateral: vec!["color mode (Light/Dark)".into(), "accent color".into()],
            navigation_uri: Some("ms-settings:personalization-background".into()),
            navigation_hint: "Open ms-settings:personalization-background without changing color mode or theme.".into(),
            preferred_method: "windows_uia".into(),
            verification_postcondition: "Background setting reflects the requested image/choice.".into(),
            ambiguous_clarification: None,
        });
    }

    // Accent color
    if low.contains("accent color") || low.contains("accent colour") {
        return Some(SemanticPlan {
            requested_outcome: "Windows accent color updated".into(),
            target_component: "Windows Settings -> Personalization -> Colors".into(),
            allowed_scope: "accent color control ONLY".into(),
            forbidden_collateral: vec!["color mode (Light/Dark)".into(), "desktop wallpaper".into()],
            navigation_uri: Some("ms-settings:colors".into()),
            navigation_hint: "Open ms-settings:colors and adjust only the accent color control.".into(),
            preferred_method: "windows_uia".into(),
            verification_postcondition: "Accent color selection updated and verified.".into(),
            ambiguous_clarification: None,
        });
    }

    // Display brightness
    if low.contains("brightness") && (low.contains("increase") || low.contains("decrease") || low.contains("set") || low.contains("turn")) {
        return Some(SemanticPlan {
            requested_outcome: "Display brightness adjusted".into(),
            target_component: "Windows Settings -> System -> Display".into(),
            allowed_scope: "brightness slider ONLY".into(),
            forbidden_collateral: vec!["night light".into(), "resolution".into(), "scale".into()],
            navigation_uri: Some("ms-settings:display".into()),
            navigation_hint: "Open ms-settings:display and adjust only the Brightness RangeValue slider.".into(),
            preferred_method: "windows_uia".into(),
            verification_postcondition: "Brightness slider readback matches target.".into(),
            ambiguous_clarification: None,
        });
    }

    // Form filling (triggers persistent FormController rather than single-field loops!)
    if low.contains("fill") && (low.contains("form") || low.contains("fields") || low.contains("registration")) {
        return Some(SemanticPlan {
            requested_outcome: "All applicable form fields populated and verified".into(),
            target_component: "Active browser or native application form".into(),
            allowed_scope: "map available values to matching fields only; do not invent missing values or auto-submit without authorization".into(),
            forbidden_collateral: vec!["invented personal data".into(), "unrequested final submission".into()],
            navigation_uri: None,
            navigation_hint: "Inspect entire form first (browser_inspect_form / uia_snapshot), build field checklist, fill ALL available fields in order, verify each field, and report any missing required fields ONCE.".into(),
            preferred_method: "browser_semantic_or_uia".into(),
            verification_postcondition: "Every applicable field matches its intended value via readback.".into(),
            ambiguous_clarification: None,
        });
    }

    // Ambiguous destructive/broad wording check
    if low == "fix my pc" || low == "change my look" || low == "make it better" || low == "customize my pc" {
        return Some(SemanticPlan {
            requested_outcome: "Clarify exact desired system change".into(),
            target_component: "User clarification".into(),
            allowed_scope: "no changes until clarified".into(),
            forbidden_collateral: vec!["all unrequested system settings".into()],
            navigation_uri: None,
            navigation_hint: "Ask one short clarifying question before changing anything.".into(),
            preferred_method: "ask_user".into(),
            verification_postcondition: "User confirms exact desired change.".into(),
            ambiguous_clarification: Some("What would you like changed — for example Light/Dark mode, wallpaper, or display scaling?".into()),
        });
    }

    None
}

/// Checks whether a proposed action violates a semantic plan's collateral-change policy.
pub fn violates_collateral_policy(plan: &SemanticPlan, proposed_tool: &str, proposed_args: &str) -> Option<String> {
    let low_args = proposed_args.to_lowercase();
    let low_tool = proposed_tool.to_lowercase();
    if plan.target_component.contains("Colors") && plan.allowed_scope.contains("color mode") {
        if low_args.contains("wallpaper") || low_args.contains("background") || low_args.contains("personalization-background") {
            return Some("Collateral-change guard blocked wallpaper/background modification while user only asked for Windows color mode.".into());
        }
        if low_args.contains("theme") && !low_args.contains("light") && !low_args.contains("dark") && !low_tool.contains("open_url") {
            return Some("Collateral-change guard blocked full theme bundle change while user only asked for color mode.".into());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_mode_targets_colors_and_blocks_wallpaper_collateral() {
        let plan = analyze_intent("Turn my PC to light mode").expect("semantic plan expected");
        assert_eq!(plan.navigation_uri.as_deref(), Some("ms-settings:colors"));
        assert!(plan.requested_outcome.contains("Light"));
        assert!(violates_collateral_policy(&plan, "open_url", "ms-settings:personalization-background").is_some());
        assert!(violates_collateral_policy(&plan, "click", "{\"label\": \"wallpaper\"}").is_some());
        assert!(violates_collateral_policy(&plan, "uia_select_dropdown", "{\"option\": \"Light\"}").is_none());
    }

    #[test]
    fn ambiguous_broad_requests_ask_instead_of_guessing() {
        let plan = analyze_intent("customize my pc").unwrap();
        assert!(plan.ambiguous_clarification.is_some());
        assert_eq!(plan.preferred_method, "ask_user");
    }

    #[test]
    fn form_fill_plan_forbids_invented_values_and_unrequested_submit() {
        let plan = analyze_intent("Fill out this entire registration form").unwrap();
        assert!(plan.forbidden_collateral.iter().any(|x| x.contains("invented")));
        assert!(plan.forbidden_collateral.iter().any(|x| x.contains("submission")));
    }
}
