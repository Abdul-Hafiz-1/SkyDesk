"""
Offline local TTS worker for SkyDesk using Piper TTS (CPU-first, zero cloud cost)
with clean fallback to Windows SAPI System.Speech.Synthesis if no Piper voice ONNX file
is present yet.

Explicit structured event protocol (stdout, UTF-8, line-buffered):
  stdin:  SPEAK:<text>   |   STOP   |   QUIT
  stdout: READY          |   STARTED:<text>   |   FINISHED   |   STOPPED   |   ERROR:<msg>
"""

import os
import sys
import threading
import wave
import io


def emit(line: str) -> None:
    try:
        sys.stdout.write(line + "\n")
        sys.stdout.flush()
    except Exception:
        pass


class TtsEngine:
    def __init__(self) -> None:
        self._stop = threading.Event()
        self._piper = None
        self._voice_path = None
        local = os.environ.get("LOCALAPPDATA", "")
        voice_dir = os.path.join(local, "SkyDesk", "voices")
        if os.path.isdir(voice_dir):
            for f in os.listdir(voice_dir):
                if f.endswith(".onnx"):
                    self._voice_path = os.path.join(voice_dir, f)
                    break
        if self._voice_path:
            try:
                from piper.voice import PiperVoice
                self._piper = PiperVoice.load(self._voice_path)
            except Exception as exc:
                emit(f"ERROR:Piper load failed ({exc}), using Windows SAPI fallback.")
                self._piper = None

    def stop(self) -> None:
        self._stop.set()
        try:
            import sounddevice as sd
            sd.stop()
        except Exception:
            pass

    def speak(self, text: str) -> None:
        self._stop.clear()
        text = text.strip()
        if not text:
            return
        preview = text[:60].replace("\n", " ")
        emit(f"STARTED:{preview}")

        if self._piper is not None:
            try:
                import numpy as np
                import sounddevice as sd
                buf = io.BytesIO()
                with wave.open(buf, "wb") as wf:
                    self._piper.synthesize(text, wf)
                if self._stop.is_set():
                    emit("STOPPED")
                    return
                buf.seek(0)
                with wave.open(buf, "rb") as wf:
                    sr = wf.getframerate()
                    pcm = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16).astype(np.float32) / 32768.0
                sd.play(pcm, samplerate=sr, blocking=False)
                while sd.get_stream() is not None and sd.get_stream().active:
                    if self._stop.wait(0.04):
                        sd.stop()
                        emit("STOPPED")
                        return
                emit("FINISHED")
                return
            except Exception as exc:
                emit(f"ERROR:Piper synth failed: {exc}")

        # Zero-download offline Windows SAPI fallback
        try:
            import subprocess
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
            while proc.poll() is None:
                if self._stop.wait(0.04):
                    proc.terminate()
                    emit("STOPPED")
                    return
            if proc.returncode != 0:
                err = (proc.stderr.read() or "").strip() if proc.stderr else ""
                emit(f"ERROR:SAPI TTS exited {proc.returncode}: {err}")
                return
            emit("FINISHED")
        except Exception as exc:
            emit(f"ERROR:Local TTS failed: {exc}")


def main() -> None:
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    engine = TtsEngine()
    emit("READY")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        if line == "QUIT":
            engine.stop()
            break
        if line == "STOP":
            engine.stop()
            emit("STOPPED")
            continue
        if line.startswith("SPEAK:"):
            engine.stop()
            msg = line[6:].strip()
            threading.Thread(target=engine.speak, args=(msg,), daemon=True).start()


if __name__ == "__main__":
    main()
