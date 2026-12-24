"""
Offline local TTS worker for SkyDesk using Piper TTS (CPU-first, zero cloud cost)
with clean fallback to Windows SAPI System.Speech.Synthesis if no Piper voice ONNX file
is installed yet.

Structured stdout protocol (UTF-8, line-buffered; diagnostics go to stderr only):
  stdin:  SPEAK:<id>:<text>  |  STOP:<id>  |  PING:<id>  |  STATUS  |  QUIT
  (legacy `SPEAK:<text>` and `STOP` without request ID remain supported)

  stdout: READY:<backend>
          STARTED:<id>:<preview>
          FINISHED:<id>
          STOPPED:<id>
          PONG:<id>:<backend>
          STATUS:<backend>:<voice_path_or_none>
          ERROR:<id>:<msg>
"""

import io
import os
import subprocess
import sys
import threading
import time
import wave


def log_err(msg: str) -> None:
    try:
        sys.stderr.write(f"[tts_worker] {msg}\n")
        sys.stderr.flush()
    except Exception:
        pass


def emit(line: str) -> None:
    try:
        sys.stdout.write(line + "\n")
        sys.stdout.flush()
    except Exception:
        pass


def detect_piper_module():
    try:
        from piper.voice import PiperVoice
        return PiperVoice
    except Exception:
        try:
            from piper_tts.voice import PiperVoice  # type: ignore
            return PiperVoice
        except Exception:
            return None


class TtsEngine:
    def __init__(self) -> None:
        self._stop = threading.Event()
        self._lock = threading.Lock()
        self._active_proc = None
        self._piper = None
        self._voice_path = None
        self.backend = "sapi"

        local = os.environ.get("LOCALAPPDATA", "")
        voice_dir = os.path.join(local, "SkyDesk", "voices")
        if os.path.isdir(voice_dir):
            for f in sorted(os.listdir(voice_dir)):
                if f.endswith(".onnx"):
                    self._voice_path = os.path.join(voice_dir, f)
                    break

        piper_cls = detect_piper_module()
        if self._voice_path and piper_cls is not None:
            try:
                self._piper = piper_cls.load(self._voice_path)
                self.backend = "piper"
                log_err(f"loaded piper voice: {self._voice_path}")
            except Exception as exc:
                emit(f"ERROR:0:Piper load failed ({exc}); using Windows SAPI fallback.")
                self._piper = None
                self.backend = "sapi"
        elif self._voice_path and piper_cls is None:
            log_err("Piper voice file found but piper/piper_tts package missing; using SAPI.")
        else:
            log_err(f"No Piper .onnx voice in {voice_dir}; using Windows SAPI offline fallback.")

    def status_line(self) -> str:
        voice = self._voice_path if self._voice_path else "none"
        return f"STATUS:{self.backend}:{voice}"

    def stop(self) -> None:
        self._stop.set()
        with self._lock:
            proc = self._active_proc
            self._active_proc = None
        if proc is not None and proc.poll() is None:
            try:
                proc.terminate()
            except Exception:
                pass
        try:
            import sounddevice as sd
            sd.stop()
        except Exception:
            pass

    def speak(self, req_id: str, text: str) -> None:
        self._stop.clear()
        text = text.strip()
        if not text:
            emit(f"ERROR:{req_id}:Empty speech text.")
            return
        preview = text[:60].replace("\n", " ").replace(":", " ")
        emit(f"STARTED:{req_id}:{preview}")

        if self._piper is not None:
            try:
                import numpy as np
                import sounddevice as sd
                buf = io.BytesIO()
                with wave.open(buf, "wb") as wf:
                    self._piper.synthesize(text, wf)
                if self._stop.is_set():
                    emit(f"STOPPED:{req_id}")
                    return
                buf.seek(0)
                with wave.open(buf, "rb") as wf:
                    sr = wf.getframerate()
                    pcm = (
                        np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16)
                        .astype(np.float32)
                        / 32768.0
                    )
                sd.play(pcm, samplerate=sr, blocking=False)
                t_start = time.monotonic()
                win = max(1, int(sr * 0.06))
                while sd.get_stream() is not None and sd.get_stream().active:
                    idx = int((time.monotonic() - t_start) * sr)
                    seg = pcm[idx : idx + win]
                    if len(seg) > 0:
                        rms = float(np.sqrt(np.mean(seg * seg)))
                        lvl = min(1.0, max(0.0, rms / 0.22))
                        emit(f"LEVEL:{lvl:.3f}")
                    if self._stop.wait(0.085):
                        sd.stop()
                        emit(f"STOPPED:{req_id}")
                        return
                emit(f"FINISHED:{req_id}")
                return
            except Exception as exc:
                emit(f"ERROR:{req_id}:Piper playback failed ({exc}); trying SAPI.")

        # Zero-download offline Windows SAPI fallback
        try:
            safe = text.replace("'", "''")
            ps = (
                "Add-Type -AssemblyName System.Speech; "
                "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; "
                f"$s.Speak('{safe}')"
            )
            proc = subprocess.Popen(
                ["powershell.exe", "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", ps],
                creationflags=0x08000000,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            with self._lock:
                self._active_proc = proc
            while proc.poll() is None:
                if self._stop.wait(0.04):
                    try:
                        proc.terminate()
                    except Exception:
                        pass
                    with self._lock:
                        if self._active_proc is proc:
                            self._active_proc = None
                    emit(f"STOPPED:{req_id}")
                    return
            with self._lock:
                if self._active_proc is proc:
                    self._active_proc = None
            if proc.returncode != 0:
                err = (proc.stderr.read() or "").strip() if proc.stderr else ""
                emit(f"ERROR:{req_id}:SAPI TTS exited {proc.returncode}: {err}")
                return
            emit(f"FINISHED:{req_id}")
        except Exception as exc:
            emit(f"ERROR:{req_id}:Local TTS failed: {exc}")


def parse_speak_cmd(rest: str) -> tuple[str, str]:
    # SPEAK:<numeric_id>:<text> or legacy SPEAK:<text>
    parts = rest.split(":", 1)
    if len(parts) == 2 and parts[0].isdigit():
        return parts[0], parts[1].strip()
    return "0", rest.strip()


def main() -> None:
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
        sys.stderr.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    engine = TtsEngine()
    emit(f"READY:{engine.backend}")
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        if line == "QUIT":
            engine.stop()
            break
        if line == "STATUS":
            emit(engine.status_line())
            continue
        if line.startswith("PING"):
            parts = line.split(":", 1)
            rid = parts[1].strip() if len(parts) == 2 and parts[1].strip() else "0"
            emit(f"PONG:{rid}:{engine.backend}")
            continue
        if line == "STOP" or line.startswith("STOP:"):
            parts = line.split(":", 1)
            rid = parts[1].strip() if len(parts) == 2 and parts[1].strip() else "0"
            engine.stop()
            emit(f"STOPPED:{rid}")
            continue
        if line.startswith("SPEAK:"):
            engine.stop()
            rid, msg = parse_speak_cmd(line[6:])
            threading.Thread(target=engine.speak, args=(rid, msg), daemon=True).start()
            continue
        emit(f"ERROR:0:Unknown TTS command: {line[:40]}")
    log_err("exiting")


if __name__ == "__main__":
    main()
