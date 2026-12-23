//! Multi-step agent runtime implementing:
//! Understand -> Load Context -> Reason -> Validate -> Check Permission -> Act -> Observe -> Verify -> Feed Result Back -> Reply.
//! Bounded by MAX_STEPS (8) and MAX_DURATION (45s) with live cancellation checks.

#![allow(dead_code)]

use crate::agent::tools::{self, ToolCall, ToolResult};
use crate::ai;
use crate::conversation::Role;
use crate::diagnostics;
use crate::security;
use crate::settings::AppSettings;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const MAX_AGENT_STEPS: usize = 8;
pub const MAX_AGENT_DURATION: Duration = Duration::from_secs(45);

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Status(String),
    ToolStarted { name: String, args: String },
    ToolFinished(ToolResult),
    AwaitingConfirm { call: ToolCall, reason: String },
    Finished { reply: String, provider: String, items: Vec<String> },
    Cancelled(String),
    Failed(String),
}

pub fn run_turn(
    turn_id: u64,
    user_input: &str,
    history: &[(Role, String)],
    settings: &AppSettings,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(AgentEvent),
) {
    let started = Instant::now();
    let mut local_history: Vec<(Role, String)> = history.to_vec();
    let mut last_items: Vec<String> = Vec::new();
    let mut provider_used: String;
    let mut completed_steps: Vec<String> = Vec::new();

    diagnostics::record(turn_id, "agent_start", true, format!("input_len={}", user_input.len()));

    for step in 0..MAX_AGENT_STEPS {
        if cancel.load(Ordering::Relaxed) || security::is_killed() {
            let msg = if completed_steps.is_empty() {
                "Cancelled before any action ran.".to_string()
            } else {
                format!("Cancelled. Completed before stop: {}", completed_steps.join("; "))
            };
            diagnostics::record(turn_id, "cancelled", false, &msg);
            emit(AgentEvent::Cancelled(msg));
            return;
        }
        if started.elapsed() > MAX_AGENT_DURATION {
            let msg = "Stopped: agent step time limit reached (45s).".to_string();
            diagnostics::record(turn_id, "timeout", false, &msg);
            emit(AgentEvent::Failed(msg));
            return;
        }

        emit(AgentEvent::Status(if step == 0 {
            "Thinking…".to_string()
        } else {
            format!("Reasoning (step {})…", step + 1)
        }));

        let prompt_for_step = if step == 0 {
            user_input.to_string()
        } else {
            "Continue based on the tool result above. Call another tool if needed, or return final_reply.".to_string()
        };

        let (raw_resp, prov) = match ai::ask_agent_step(&prompt_for_step, &local_history, settings) {
            Ok(v) => v,
            Err(err) => {
                diagnostics::record(turn_id, "provider_error", false, &err);
                emit(AgentEvent::Failed(err));
                return;
            }
        };
        provider_used = prov;
        diagnostics::record(
            turn_id,
            "ai_response",
            true,
            format!("step={} provider={} len={}", step + 1, provider_used, raw_resp.len()),
        );

        let decision = tools::parse_agent_decision(&raw_resp);

        if let Some(rtc) = decision.tool_call {
            let call = ToolCall {
                id: format!("t{turn_id}_s{}", step + 1),
                name: rtc.name,
                arguments: rtc.arguments,
            };
            let args_preview: String = call.arguments.to_string().chars().take(120).collect();
            diagnostics::record(turn_id, "tool_selected", true, format!("{} {}", call.name, args_preview));
            emit(AgentEvent::ToolStarted {
                name: call.name.clone(),
                args: args_preview,
            });
            emit(AgentEvent::Status(format!("Executing {}…", call.name)));

            let res = tools::execute_tool(
                &call,
                &settings.cursor_speed,
                cancel,
                !settings.confirm_risky_actions,
            );
            diagnostics::record(
                turn_id,
                "tool_result",
                res.ok,
                format!("{} ok={} verified={} {}ms", res.name, res.ok, res.verified, res.elapsed_ms),
            );
            if res.output.starts_with("AWAITING_CONFIRMATION:") {
                emit(AgentEvent::AwaitingConfirm {
                    call,
                    reason: res.output.clone(),
                });
                return;
            }
            if !res.items.is_empty() {
                last_items = res.items.clone();
            }
            if res.ok {
                completed_steps.push(format!("{}{}", res.name, if res.verified { " (verified)" } else { "" }));
            }
            local_history.push((
                Role::Assistant,
                format!("Called tool `{}` with {}", call.name, call.arguments),
            ));
            local_history.push((
                Role::Tool,
                format!(
                    "Tool `{}` result (ok={}, verified={}): {}",
                    res.name, res.ok, res.verified, res.output
                ),
            ));
            emit(AgentEvent::ToolFinished(res));
            continue;
        }

        // Legacy fallback: `{"reply":"...","command":"open notepad"}`
        let reply = if !decision.final_reply.trim().is_empty() {
            decision.final_reply.trim().to_string()
        } else {
            decision.reply.trim().to_string()
        };
        diagnostics::record(turn_id, "agent_finished", true, format!("steps={} provider={}", step + 1, provider_used));
        emit(AgentEvent::Finished {
            reply: if reply.is_empty() { "Done.".to_string() } else { reply },
            provider: provider_used,
            items: last_items,
        });
        return;
    }

    let msg = format!(
        "Reached maximum tool steps ({MAX_AGENT_STEPS}). Completed: {}",
        completed_steps.join(", ")
    );
    diagnostics::record(turn_id, "max_steps", false, &msg);
    emit(AgentEvent::Failed(msg));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_before_step_zero_emits_cancelled() {
        let cancel = AtomicBool::new(true);
        let settings = AppSettings::default();
        let mut events = Vec::new();
        run_turn(999, "open notepad", &[], &settings, &cancel, &mut |ev| {
            events.push(ev);
        });
        assert!(matches!(events.last(), Some(AgentEvent::Cancelled(_))));
    }
}
