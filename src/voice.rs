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

    /// Optional local TTS process manager (Piper TTS with Windows SAPI fallback).
    pub struct LocalTts {
        child: Child,
        stdin: Option<std::process::ChildStdin>,
    }

    impl LocalTts {
        pub fn spawn() -> Option<Self> {
            let script = tts_script_path()?;
            let mut cmd = Command::new("python");
            cmd.arg("-u")
                .arg(script)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let mut child = cmd.spawn().ok()?;
            let stdin = child.stdin.take();
            Some(Self { child, stdin })
        }

        pub fn speak(&mut self, text: &str) {
            use std::io::Write;
            if let Some(sin) = self.stdin.as_mut() {
                let clean = text.replace('\n', " ").replace('\r', " ");
                let _ = writeln!(sin, "SPEAK:{clean}");
                let _ = sin.flush();
            }
        }

        pub fn stop(&mut self) {
            use std::io::Write;
            if let Some(sin) = self.stdin.as_mut() {
                let _ = writeln!(sin, "STOP");
                let _ = sin.flush();
            }
        }
    }

    impl Drop for LocalTts {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn tts_script_path() -> Option<std::path::PathBuf> {
        let candidates = [
            std::env::current_dir().ok().map(|d| d.join("scripts").join("tts_worker.py")),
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
