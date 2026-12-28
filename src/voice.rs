//! Free, local speech-to-text through the speech engine that ships with Windows
//! (System.Speech / SAPI Desktop recognizer). No account, key, or network call.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Status(String),
    Ready,
    Level(f32),
    Text(String),
    Error(String),
    Exited,
}

pub struct VoiceProcess {
    child: Child,
    pub rx: Receiver<VoiceEvent>,
}

impl VoiceProcess {
    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for VoiceProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

/// PowerShell script run by the child process. It emits one recognition result per
/// line ("TEXT:<words>"), "READY" once the microphone is open, or "ERROR:<why>".
const VOICE_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
try {
    Add-Type -AssemblyName System.Speech
    $culture = $null
    try { $culture = [System.Globalization.CultureInfo]::GetCultureInfo('en-US') } catch {}
    $rec = $null
    $installed = [System.Speech.Recognition.SpeechRecognitionEngine]::InstalledRecognizers()
    if ($culture -ne $null) {
        foreach ($r in $installed) {
            if ($r.Culture.Name -eq $culture.Name) {
                try { $rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine($r) } catch {}
                break
            }
        }
    }
    if ($rec -eq $null) {
        if ($installed.Count -gt 0) {
            $rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine($installed[0])
        } else {
            $rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine
        }
    }
    $dictation = New-Object System.Speech.Recognition.DictationGrammar
    $rec.LoadGrammar($dictation)
    $rec.SetInputToDefaultAudioDevice()
    [Console]::Out.WriteLine('READY')
    [Console]::Out.Flush()
    $timeout = [TimeSpan]::FromSeconds(2)
    while ($true) {
        $result = $rec.Recognize($timeout)
        if ($result -ne $null) {
            $text = $result.Text
            if ($text -and $text.Trim().Length -gt 0) {
                [Console]::Out.WriteLine('TEXT:' + $text.Trim())
                [Console]::Out.Flush()
            }
        }
    }
} catch {
    [Console]::Out.WriteLine('ERROR:' + $_.Exception.Message)
    [Console]::Out.Flush()
}
"#;

    /// Authoritative voice session lifecycle state.
    #[allow(dead_code)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum VoiceLifecycle {
        Idle,
        Listening,
        Transcribing,
        Processing,
        Executing,
        Speaking,
        Interrupted,
        Error,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub enum TtsEvent {
        Ready(String),
        Pong(u64, String),
        Status { backend: String, voice: String },
        Started { id: u64, preview: String },
        Level(f32),
        Finished(u64),
        Stopped(u64),
        Error { id: u64, message: String },
        Exited,
    }

    pub fn parse_tts_event(line: &str) -> Option<TtsEvent> {
        let t = line.trim();
        if t == "READY" {
            Some(TtsEvent::Ready("sapi".to_string()))
        } else if let Some(rest) = t.strip_prefix("READY:") {
            Some(TtsEvent::Ready(rest.trim().to_string()))
        } else if let Some(rest) = t.strip_prefix("PONG:") {
            let mut parts = rest.splitn(2, ':');
            let id = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let backend = parts.next().unwrap_or("sapi").trim().to_string();
            Some(TtsEvent::Pong(id, backend))
        } else if let Some(rest) = t.strip_prefix("STATUS:") {
            let mut parts = rest.splitn(2, ':');
            let backend = parts.next().unwrap_or("sapi").trim().to_string();
            let voice = parts.next().unwrap_or("none").trim().to_string();
            Some(TtsEvent::Status { backend, voice })
        } else if let Some(rest) = t.strip_prefix("STARTED:") {
            let mut parts = rest.splitn(2, ':');
            let first = parts.next().unwrap_or("");
            if let (Ok(id), Some(prev)) = (first.parse::<u64>(), parts.next()) {
                Some(TtsEvent::Started { id, preview: prev.trim().to_string() })
            } else {
                Some(TtsEvent::Started { id: 0, preview: rest.trim().to_string() })
            }
        } else if let Some(rest) = t.strip_prefix("LEVEL:") {
            rest.trim().parse::<f32>().ok().map(|v| TtsEvent::Level(v.clamp(0.0, 1.0)))
        } else if t == "FINISHED" {
            Some(TtsEvent::Finished(0))
        } else if let Some(rest) = t.strip_prefix("FINISHED:") {
            let id = rest.trim().parse::<u64>().unwrap_or(0);
            Some(TtsEvent::Finished(id))
        } else if t == "STOPPED" {
            Some(TtsEvent::Stopped(0))
        } else if let Some(rest) = t.strip_prefix("STOPPED:") {
            let id = rest.trim().parse::<u64>().unwrap_or(0);
            Some(TtsEvent::Stopped(id))
        } else if let Some(rest) = t.strip_prefix("ERROR:") {
            let mut parts = rest.splitn(2, ':');
            let first = parts.next().unwrap_or("");
            if let (Ok(id), Some(msg)) = (first.parse::<u64>(), parts.next()) {
                Some(TtsEvent::Error { id, message: msg.trim().to_string() })
            } else {
                Some(TtsEvent::Error { id: 0, message: rest.trim().to_string() })
            }
        } else {
            None
        }
    }

    /// Optional local TTS process manager (Piper TTS with Windows SAPI fallback)
    /// with request IDs, backend detection, stdout/stderr event reporting, and graceful `QUIT`.
    pub struct LocalTts {
        child: Child,
        stdin: Option<std::process::ChildStdin>,
        pub rx: Receiver<TtsEvent>,
        pub speaking: bool,
        pub backend: String,
        pub voice_path: Option<String>,
        next_id: u64,
        pub active_id: Option<u64>,
        pub last_error: Option<String>,
        started_at: Option<std::time::Instant>,
    }

    impl LocalTts {
        pub fn spawn() -> Option<Self> {
            let script = tts_script_path()?;
            let mut cmd = Command::new("python");
            cmd.arg("-u")
                .arg(script)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let mut child = cmd.spawn().ok()?;
            let stdin = child.stdin.take();
            let stdout = child.stdout.take()?;
            let stderr = child.stderr.take();
            let (tx, rx) = mpsc::channel::<TtsEvent>();

            let tx_out = tx.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(ev) = parse_tts_event(&line) {
                        let _ = tx_out.send(ev);
                    }
                }
                let _ = tx_out.send(TtsEvent::Exited);
            });

            if let Some(err_stream) = stderr {
                thread::spawn(move || {
                    let reader = BufReader::new(err_stream);
                    for line in reader.lines().map_while(Result::ok) {
                        let t = line.trim();
                        if !t.is_empty() && !t.starts_with("[tts_worker]") {
                            let _ = tx.send(TtsEvent::Error { id: 0, message: t.to_string() });
                        } else if !t.is_empty() {
                            crate::diagnostics::record(0, "tts_worker", true, t);
                        }
                    }
                });
            }

            Some(Self {
                child,
                stdin,
                rx,
                speaking: false,
                backend: "unknown".to_string(),
                voice_path: None,
                next_id: 1,
                active_id: None,
                last_error: None,
                started_at: None,
            })
        }

        pub fn speak(&mut self, text: &str) -> u64 {
            use std::io::Write;
            let id = self.next_id;
            self.next_id += 1;
            if let Some(sin) = self.stdin.as_mut() {
                let clean = text.replace('\n', " ").replace('\r', " ");
                if writeln!(sin, "SPEAK:{id}:{clean}").is_ok() {
                    let _ = sin.flush();
                    // Wait for STARTED event before claiming speaking=true?
                    // Track active_id immediately; UI only marks speaking once STARTED arrives!
                    self.active_id = Some(id);
                    self.started_at = Some(std::time::Instant::now());
                    return id;
                }
            }
            self.speaking = false;
            self.active_id = None;
            self.last_error = Some("TTS worker pipe unavailable.".to_string());
            0
        }

        pub fn stop(&mut self) {
            use std::io::Write;
            let rid = self.active_id.unwrap_or(0);
            if let Some(sin) = self.stdin.as_mut() {
                let _ = writeln!(sin, "STOP:{rid}");
                let _ = sin.flush();
            }
            self.speaking = false;
            self.active_id = None;
            self.started_at = None;
        }

        #[allow(dead_code)]
        pub fn request_status(&mut self) {
            use std::io::Write;
            if let Some(sin) = self.stdin.as_mut() {
                let _ = writeln!(sin, "STATUS");
                let _ = sin.flush();
            }
        }

        pub fn poll_events(&mut self) -> Vec<TtsEvent> {
            let mut out = Vec::new();
            while let Ok(ev) = self.rx.try_recv() {
                match &ev {
                    TtsEvent::Ready(b) => {
                        self.backend = b.clone();
                    }
                    TtsEvent::Status { backend, voice } => {
                        self.backend = backend.clone();
                        self.voice_path = if voice == "none" { None } else { Some(voice.clone()) };
                    }
                    TtsEvent::Started { id, .. } => {
                        self.active_id = Some(*id);
                        self.speaking = true;
                        self.last_error = None;
                    }
                    TtsEvent::Finished(id) | TtsEvent::Stopped(id) => {
                        if self.active_id.is_none() || self.active_id == Some(*id) || *id == 0 {
                            self.speaking = false;
                            self.active_id = None;
                            self.started_at = None;
                        }
                    }
                    TtsEvent::Error { id, message } => {
                        self.last_error = Some(message.clone());
                        if self.active_id == Some(*id) || *id == 0 {
                            self.speaking = false;
                            self.active_id = None;
                            self.started_at = None;
                        }
                    }
                    TtsEvent::Exited => {
                        self.speaking = false;
                        self.active_id = None;
                        self.started_at = None;
                    }
                    TtsEvent::Pong(_, b) => {
                        self.backend = b.clone();
                    }
                    TtsEvent::Level(_) => {}
                }
                out.push(ev);
            }
            // Timeout guard: if worker accepted SPEAK but never sent STARTED/FINISHED within 10 s.
            if let Some(t0) = self.started_at {
                if !self.speaking && t0.elapsed() > std::time::Duration::from_secs(10) {
                    let msg = "TTS acknowledgement timed out (10 s).".to_string();
                    self.last_error = Some(msg.clone());
                    let id = self.active_id.unwrap_or(0);
                    self.active_id = None;
                    self.started_at = None;
                    out.push(TtsEvent::Error { id, message: msg });
                }
            }
            out
        }
    }

    impl Drop for LocalTts {
        fn drop(&mut self) {
            use std::io::Write;
            if let Some(mut sin) = self.stdin.take() {
                let _ = writeln!(sin, "QUIT");
                let _ = sin.flush();
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while std::time::Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(25));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn tts_script_path() -> Option<std::path::PathBuf> {
        let candidates = [
            std::env::current_dir().ok().map(|d| d.join("scripts").join("tts_worker.py")),
            std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("scripts").join("tts_worker.py"))),
            std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).map(|d| d.join("scripts").join("tts_worker.py"))),
            Some(crate::settings::data_dir().join("tts_worker.py")),
        ];
        candidates.into_iter().flatten().find(|p| p.exists())
    }

fn parakeet_script_path() -> Option<std::path::PathBuf> {
    let candidates = [
        std::env::current_dir().ok().map(|d| d.join("scripts").join("parakeet_stt.py")),
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("scripts").join("parakeet_stt.py"))),
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).map(|d| d.join("scripts").join("parakeet_stt.py"))),
        Some(crate::settings::data_dir().join("parakeet_stt.py")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub fn spawn(ctx: egui::Context, engine: &str, mic_device: Option<i32>) -> Result<VoiceProcess, String> {
    let mut cmd = if engine == "parakeet" {
        if let Some(script) = parakeet_script_path() {
            let mut c = Command::new("python");
            c.arg("-u").arg(script);
            if let Some(idx) = mic_device {
                c.arg("--device").arg(idx.to_string());
            }
            c
        } else {
            return Err("Parakeet script scripts/parakeet_stt.py not found. Switch Voice engine to Windows Speech in Settings.".to_string());
        }
    } else {
        // -EncodedCommand takes UTF-16LE base64.
        let mut utf16 = Vec::with_capacity(VOICE_SCRIPT.len() * 2);
        for unit in VOICE_SCRIPT.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let encoded = STANDARD.encode(utf16);
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ]);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start Windows speech recognition: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Speech process has no output pipe.".to_string())?;
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel::<VoiceEvent>();

    let tx_out = tx.clone();
    let ctx_out = ctx.clone();
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            let event = if line == "READY" {
                VoiceEvent::Ready
            } else if let Some(rest) = line.strip_prefix("LEVEL:") {
                if let Ok(lvl) = rest.trim().parse::<f32>() {
                    VoiceEvent::Level(lvl.clamp(0.0, 1.0))
                } else {
                    continue;
                }
            } else if let Some(rest) = line.strip_prefix("STATUS:") {
                VoiceEvent::Status(rest.trim().to_string())
            } else if let Some(rest) = line.strip_prefix("TEXT:") {
                VoiceEvent::Text(rest.trim().to_string())
            } else if let Some(rest) = line.strip_prefix("ERROR:") {
                VoiceEvent::Error(rest.trim().to_string())
            } else {
                continue;
            };
            let _ = tx_out.send(event);
            ctx_out.request_repaint();
        }
        let _ = tx_out.send(VoiceEvent::Exited);
        ctx_out.request_repaint();
    });

    if let Some(stderr) = stderr {
        let tx_err = tx;
        let ctx_err = ctx.clone();
        thread::spawn(move || {
            let reader = BufReader::new(stderr);
            let mut first = String::new();
            for line in reader.lines().map_while(Result::ok) {
                if first.is_empty() && !line.trim().is_empty() {
                    first = line.trim().to_string();
                }
            }
            if !first.is_empty() {
                let _ = tx_err.send(VoiceEvent::Error(first));
                ctx_err.request_repaint();
            }
        });
    }

    Ok(VoiceProcess { child, rx })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tts_worker_events() {
        assert_eq!(parse_tts_event("READY"), Some(TtsEvent::Ready("sapi".to_string())));
        assert_eq!(parse_tts_event("READY:piper"), Some(TtsEvent::Ready("piper".to_string())));
        assert_eq!(parse_tts_event("PONG:7:piper"), Some(TtsEvent::Pong(7, "piper".to_string())));
        assert_eq!(
            parse_tts_event("STATUS:sapi:none"),
            Some(TtsEvent::Status { backend: "sapi".to_string(), voice: "none".to_string() })
        );
        assert_eq!(
            parse_tts_event("STARTED:3:Hello world\r\n"),
            Some(TtsEvent::Started { id: 3, preview: "Hello world".to_string() })
        );
        assert_eq!(
            parse_tts_event("STARTED:Legacy text"),
            Some(TtsEvent::Started { id: 0, preview: "Legacy text".to_string() })
        );
        assert_eq!(parse_tts_event("FINISHED:3"), Some(TtsEvent::Finished(3)));
        assert_eq!(parse_tts_event("LEVEL:0.42"), Some(TtsEvent::Level(0.42)));
        assert_eq!(parse_tts_event("STOPPED:3"), Some(TtsEvent::Stopped(3)));
        assert_eq!(
            parse_tts_event("ERROR:3:SAPI failed"),
            Some(TtsEvent::Error { id: 3, message: "SAPI failed".to_string() })
        );
        assert_eq!(parse_tts_event("noise line"), None);
        assert_eq!(parse_tts_event(""), None);
    }
}
