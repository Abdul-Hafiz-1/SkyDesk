//! 10-category intent routing engine + safe deterministic local arithmetic evaluator.
//! Keeps deterministic operations (`open notepad`, `2 + 2`, `15% of 240`, greetings)
//! completely local with zero cloud API calls.

#![allow(dead_code)]

use crate::engine::{self, Action};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentCategory {
    LocalApplicationCommand,
    LocalSystemCommand,
    UiAutomation,
    VisualAutomation,
    GeneralQuestion,
    Mathematics,
    Conversation,
    InformationRequest,
    UnsupportedAction,
    AmbiguousRequest,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RouteResult {
    pub category: IntentCategory,
    pub local_reply: Option<String>,
    pub action: Action,
}

pub fn route(raw: &str) -> RouteResult {
    let trimmed = raw.trim();
    let low = trimmed
        .to_lowercase()
        .trim_end_matches(|c: char| matches!(c, '?' | '.' | '!'))
        .to_string();

    if trimmed.is_empty() {
        return RouteResult {
            category: IntentCategory::AmbiguousRequest,
            local_reply: Some("Say or type a command.".to_string()),
            action: Action::Unknown(String::new()),
        };
    }

    // 1. Deterministic local mathematics (zero cloud calls!).
    if let Some((expr_display, value)) = eval_math_request(&low) {
        let formatted = if (value - value.round()).abs() < 1e-9 && value.abs() < 1e15 {
            format!("{}", value.round() as i64)
        } else {
            format!("{:.6}", value).trim_end_matches('0').trim_end_matches('.').to_string()
        };
        return RouteResult {
            category: IntentCategory::Mathematics,
            local_reply: Some(format!("{expr_display} = {formatted}")),
            action: Action::ShowText(format!("{expr_display} = {formatted}")),
        };
    }

    // 2. Simple local greetings (instant zero-quota reply).
    if matches!(
        low.as_str(),
        "hi" | "hello" | "hey" | "hey skydesk" | "good morning" | "good afternoon" | "good evening"
    ) {
        return RouteResult {
            category: IntentCategory::Conversation,
            local_reply: Some("Hi! Ready to help. Try opening an app, clicking a button, or asking a question.".to_string()),
            action: Action::ShowText("Hi! Ready to help.".to_string()),
        };
    }

    // 3. Existing deterministic Tier 0 / Tier 1 / Tier 2 parser.
    let action = engine::parse(trimmed);
    let category = match &action {
        Action::Open(_) | Action::Search { .. } | Action::TileWindows { .. } => {
            IntentCategory::LocalApplicationCommand
        }
        Action::Volume(_)
        | Action::Screenshot
        | Action::ShowDesktop
        | Action::Timer(_)
        | Action::Time
        | Action::Note(_)
        | Action::ClearNotes
        | Action::ShowText(_)
        | Action::Listen
        | Action::Stop
        | Action::Help
        | Action::TypeText(_)
        | Action::PressKeys(_)
        | Action::Scroll { .. }
        | Action::MoveTo(_, _)
        | Action::MoveRel(_, _) => IntentCategory::LocalSystemCommand,
        Action::Click { .. } | Action::ClickNamed(_) => IntentCategory::UiAutomation,
        Action::InspectScreen(_) => IntentCategory::VisualAutomation,
        Action::Unknown(_) => {
            if low.starts_with("click ") || low.starts_with("press button ") || low.starts_with("toggle ") {
                IntentCategory::UiAutomation
            } else if low.starts_with("what ") || low.starts_with("who ") || low.starts_with("when ") || low.starts_with("where ") {
                IntentCategory::InformationRequest
            } else if low.starts_with("why ") || low.starts_with("how ") || low.starts_with("explain ") {
                IntentCategory::GeneralQuestion
            } else if low.split_whitespace().count() == 1 && !low.is_empty() {
                IntentCategory::AmbiguousRequest
            } else {
                IntentCategory::Conversation
            }
        }
    };

    RouteResult { category, local_reply: None, action }
}

/// Evaluates simple arithmetic expressions safely (no eval, no shell!).
/// Handles `"what is 2 + 2"`, `"15% of 240"`, `"(3 + 4) * 5"`, `"12 divided by 3"`.
pub fn eval_math_request(low: &str) -> Option<(String, f64)> {
    let mut expr = low.trim().to_string();
    for p in [
        "what is ",
        "what's ",
        "calculate ",
        "compute ",
        "solve ",
        "how much is ",
    ] {
        if let Some(rest) = expr.strip_prefix(p) {
            expr = rest.trim().to_string();
            break;
        }
    }
    expr = expr.trim_end_matches(|c: char| matches!(c, '?' | '.' | '!')).to_string();

    // Handle "X% of Y"
    if let Some((pct_s, base_s)) = expr.split_once("% of ") {
        let pct = pct_s.trim().parse::<f64>().ok()?;
        let base = base_s.trim().parse::<f64>().ok()?;
        return Some((format!("{pct}% of {base}"), (pct / 100.0) * base));
    }

    let normalized = expr
        .replace(" plus ", "+")
        .replace(" minus ", "-")
        .replace(" times ", "*")
        .replace(" multiplied by ", "*")
        .replace(" divided by ", "/")
        .replace('×', "*")
        .replace('÷', "/")
        .replace('x', "*");

    // Must contain at least one digit and one operator to be treated as arithmetic.
    if !normalized.chars().any(|c| c.is_ascii_digit())
        || !normalized.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '^'))
    {
        return None;
    }
    if !normalized
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '^' | '.' | '(' | ')' | ' '))
    {
        return None;
    }
    let val = parse_expr(&normalized)?;
    if !val.is_finite() {
        return None;
    }
    Some((expr, val))
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

fn parse_expr(s: &str) -> Option<f64> {
    let mut p = Parser { bytes: s.as_bytes(), pos: 0 };
    let v = p.add_sub()?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(v)
    } else {
        None
    }
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }
    fn add_sub(&mut self) -> Option<f64> {
        let mut v = self.mul_div()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    v += self.mul_div()?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    v -= self.mul_div()?;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn mul_div(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    v *= self.power()?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let d = self.power()?;
                    if d.abs() < 1e-15 {
                        return None;
                    }
                    v /= d;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.unary()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }
    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                Some(-self.unary()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.unary()
            }
            _ => self.primary(),
        }
    }
    fn primary(&mut self) -> Option<f64> {
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let v = self.add_sub()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(v);
        }
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'.')
        {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.bytes[start..self.pos]).ok()?.parse::<f64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_local_math_without_cloud() {
        let r = route("what is 2 + 2?");
        assert_eq!(r.category, IntentCategory::Mathematics);
        assert_eq!(r.local_reply.as_deref(), Some("2 + 2 = 4"));

        let r2 = route("15% of 240");
        assert_eq!(r2.local_reply.as_deref(), Some("15% of 240 = 36"));

        let r3 = route("calculate (3 + 4) * 5");
        assert_eq!(r3.local_reply.as_deref(), Some("(3 + 4) * 5 = 35"));

        let r4 = route("12 divided by 0");
        assert_ne!(r4.category, IntentCategory::Mathematics);
    }

    #[test]
    fn routes_core_categories() {
        assert_eq!(route("open notepad").category, IntentCategory::LocalApplicationCommand);
        assert_eq!(route("volume up").category, IntentCategory::LocalSystemCommand);
        assert_eq!(route("click Save").category, IntentCategory::UiAutomation);
        assert_eq!(route("look at my screen").category, IntentCategory::VisualAutomation);
        assert_eq!(route("explain quantum computing").category, IntentCategory::GeneralQuestion);
        assert_eq!(route("hello").category, IntentCategory::Conversation);
    }
}
