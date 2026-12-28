//! Persistent IPC manager for `scripts/gemini_live.py` (`models/gemini-live-1`).
//!
//! Security invariant:
//! - API key is NEVER passed on CLI args or logged; Python loads env var or DPAPI `settings.json`.
//! - Gemini `tool_call` events ALWAYS flow back up to Rust and execute via `crate::agent::tools::execute_tool`,
//!   enforcing SkyDesk's permissions, confirmation gates, kill switch, and postcondition verification.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    Ready { model: String },
    State { state: String, detail: String },
    InputTranscript(String),
    OutputTranscript(String),
    AudioLevel { is_output: bool, level: f32 },
    TurnComplete,
    Interrupted,
    ToolCall { call_id: String, name: String, args: Value },
    SessionWarning { remaining_secs: u64 },
    SessionLimitReached { elapsed_secs: u64 },
    QuotaExhausted(String),
    AuthError(String),
    Error(String),
    Ack { id: Option<u64>, ok: bool, detail: String },
    FrameAck { frames_sent: u64, mime: String },
    FrameError(String),
    Latency { stage: String, ms: u64 },
    Exited,
}

pub fn parse_live_event(line: &str) -> Option<LiveEvent> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let ev = v.get("event")?.as_str()?;
    match ev {
        "ready" => Some(LiveEvent::Ready {
            model: v.get("model").and_then(|x| x.as_str()).unwrap_or("models/gemini-live-1").to_string(),
        }),
        "state" => Some(LiveEvent::State {
            state: v.get("state").and_then(|x| x.as_str()).unwrap_or("unknown").to_string(),
            detail: v.get("detail").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        }),
        "input_transcript" => Some(LiveEvent::InputTranscript(
            v.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        )),
        "output_transcript" => Some(LiveEvent::OutputTranscript(
            v.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        )),
        "audio_level" => Some(LiveEvent::AudioLevel {
            is_output: v.get("kind").and_then(|x| x.as_str()) == Some("out"),
            level: v.get("level").and_then(|x| x.as_f64()).unwrap_or(0.0).clamp(0.0, 1.0) as f32,
        }),
        "turn_complete" => Some(LiveEvent::TurnComplete),
        "interrupted" => Some(LiveEvent::Interrupted),
        "tool_call" => Some(LiveEvent::ToolCall {
            call_id: v.get("call_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            name: v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            args: v.get("args").cloned().unwrap_or_else(|| json!({})),
        }),
        "session_warning" => Some(LiveEvent::SessionWarning {
            remaining_secs: v.get("remaining_secs").and_then(|x| x.as_u64()).unwrap_or(0),
        }),
        "session_limit_reached" => Some(LiveEvent::SessionLimitReached {
            elapsed_secs: v.get("elapsed_secs").and_then(|x| x.as_u64()).unwrap_or(0),
        }),
        "quota_exhausted" => Some(LiveEvent::QuotaExhausted(
            v.get("detail").and_then(|x| x.as_str()).unwrap_or("Quota exhausted").to_string(),
        )),
        "auth_error" => Some(LiveEvent::AuthError(
            v.get("detail").and_then(|x| x.as_str()).unwrap_or("Auth error").to_string(),
        )),
        "error" => Some(LiveEvent::Error(
            v.get("detail").and_then(|x| x.as_str()).unwrap_or("Error").to_string(),
        )),
        "ack" => Some(LiveEvent::Ack {
            id: v.get("id").and_then(|x| x.as_u64()),
            ok: v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
            detail: v.get("error").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        }),
        "frame_ack" => Some(LiveEvent::FrameAck {
            frames_sent: v.get("frames_sent").and_then(|x| x.as_u64()).unwrap_or(0),
            mime: v.get("mime").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        }),
        "frame_error" => Some(LiveEvent::FrameError(
            v.get("detail").and_then(|x| x.as_str()).unwrap_or("Frame error").to_string(),
        )),
        "latency" => Some(LiveEvent::Latency {
            stage: v.get("stage").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            ms: v
                .get("ms_since_vad_end")
                .or_else(|| v.get("vad_end_ms"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
        }),
        _ => None,
    }
}

fn script_path() -> Option<PathBuf> {
    let candidates = [
        std::env::current_dir().ok().map(|d| d.join("scripts").join("gemini_live.py")),
        std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("scripts").join("gemini_live.py"))),
        std::env::current_exe().ok().and_then(|e| {
            e.parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .map(|d| d.join("scripts").join("gemini_live.py"))
        }),
        Some(crate::settings::data_dir().join("gemini_live.py")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub struct GeminiLiveProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    pub rx: Receiver<LiveEvent>,
    next_id: AtomicU64,
    pub state: String,
    pub active_model: String,
}

impl GeminiLiveProcess {
    pub fn spawn(ctx: egui::Context, mic_device: Option<i32>, max_session_minutes: u32) -> Result<Self, String> {
        Self::spawn_with_model(ctx, mic_device, max_session_minutes, crate::live_models::DEFAULT_LIVE_MODEL)
    }

    pub fn spawn_with_model(
        ctx: egui::Context,
        mic_device: Option<i32>,
        max_session_minutes: u32,
        model_id: &str,
    ) -> Result<Self, String> {
        let profile = crate::live_models::validate_selection(model_id)?;
        let script = script_path().ok_or_else(|| "scripts/gemini_live.py not found.".to_string())?;
        let mins = max_session_minutes.clamp(1, 60);
        let mut cmd = Command::new("python");
        cmd.arg("-u")
            .arg(script)
            .arg("--auto-connect")
            .arg("--model")
            .arg(profile.id)
            .arg("--max-session-minutes")
            .arg(mins.to_string());
        if let Some(idx) = mic_device {
            cmd.arg("--device").arg(idx.to_string());
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| format!("Could not start Gemini Live worker: {e}"))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| "Gemini Live worker missing stdout.".to_string())?;
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel::<LiveEvent>();

        let tx_out = tx.clone();
        let ctx_out = ctx.clone();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(ev) = parse_live_event(&line) {
                    let _ = tx_out.send(ev);
                    ctx_out.request_repaint();
                }
            }
            let _ = tx_out.send(LiveEvent::Exited);
            ctx_out.request_repaint();
        });

        if let Some(err_stream) = stderr {
            thread::spawn(move || {
                let reader = BufReader::new(err_stream);
                for line in reader.lines().map_while(Result::ok) {
                    let t = line.trim();
                    if !t.is_empty() {
                        crate::diagnostics::record(0, "gemini_live", true, t);
                    }
                }
            });
        }

        crate::diagnostics::record(0, "gemini_live_spawn", true, format!("model={} max_mins={mins}", profile.id));
        Ok(Self {
            child,
            stdin,
            rx,
            next_id: AtomicU64::new(1),
            state: "connecting".to_string(),
            active_model: profile.id.to_string(),
        })
    }

    fn send_json(&mut self, mut payload: Value) -> Result<u64, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("id".to_string(), json!(id));
        }
        let line = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        if let Some(sin) = self.stdin.as_mut() {
            writeln!(sin, "{line}")
                .and_then(|_| sin.flush())
                .map_err(|e| format!("Gemini Live IPC write failed: {e}"))?;
            Ok(id)
        } else {
            Err("Gemini Live worker stdin closed.".to_string())
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<u64, String> {
        self.send_json(json!({"cmd": "send_text", "text": text}))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_frame(
        &mut self,
        mime: &str,
        data_b64: &str,
        window_title: &str,
        frame_w: u32,
        frame_h: u32,
        desktop_x: i32,
        desktop_y: i32,
        desktop_w: i32,
        desktop_h: i32,
        uia_hint: &str,
    ) -> Result<u64, String> {
        self.send_json(json!({
            "cmd": "send_frame",
            "mime": mime,
            "data": data_b64,
            "window": window_title,
            "frame_w": frame_w,
            "frame_h": frame_h,
            "desktop_x": desktop_x,
            "desktop_y": desktop_y,
            "desktop_w": desktop_w,
            "desktop_h": desktop_h,
            "uia_hint": uia_hint,
        }))
    }

    pub fn set_muted(&mut self, muted: bool) -> Result<u64, String> {
        self.send_json(json!({"cmd": "set_muted", "muted": muted}))
    }

    pub fn interrupt(&mut self) -> Result<u64, String> {
        self.send_json(json!({"cmd": "interrupt"}))
    }

    pub fn send_tool_result(&mut self, call_id: &str, name: &str, result: Value) -> Result<u64, String> {
        self.send_json(json!({
            "cmd": "tool_result",
            "call_id": call_id,
            "name": name,
            "result": result,
        }))
    }

    pub fn shutdown(&mut self) {
        if let Some(mut sin) = self.stdin.take() {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let _ = writeln!(sin, "{}", json!({"id": id, "cmd": "quit"}));
            let _ = sin.flush();
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for GeminiLiveProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gemini_live_events_safely() {
        assert_eq!(
            parse_live_event(r#"{"event":"ready","model":"models/gemini-live-1"}"#),
            Some(LiveEvent::Ready { model: "models/gemini-live-1".to_string() })
        );
        assert_eq!(
            parse_live_event(r#"{"event":"state","state":"speaking","detail":"ok"}"#),
            Some(LiveEvent::State { state: "speaking".to_string(), detail: "ok".to_string() })
        );
        assert_eq!(
            parse_live_event(r#"{"event":"quota_exhausted","detail":"429 RESOURCE_EXHAUSTED"}"#),
            Some(LiveEvent::QuotaExhausted("429 RESOURCE_EXHAUSTED".to_string()))
        );
        assert_eq!(
            parse_live_event(r#"{"event":"tool_call","call_id":"c1","name":"get_weather","args":{"location":"Mangaluru"}}"#),
            Some(LiveEvent::ToolCall {
                call_id: "c1".to_string(),
                name: "get_weather".to_string(),
                args: json!({"location":"Mangaluru"}),
            })
        );
        assert_eq!(
            parse_live_event(r#"{"event":"session_limit_reached","elapsed_secs":3600}"#),
            Some(LiveEvent::SessionLimitReached { elapsed_secs: 3600 })
        );
        assert_eq!(parse_live_event("not json"), None);
    }
}
