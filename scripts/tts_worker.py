"""
Offline local TTS worker for SkyDesk using Piper TTS (CPU-first, zero cloud cost)
with clean fallback to Windows SAPI System.Speech.Synthesis if no Piper voice ONNX file
is present yet.

Usage (line-buffered stdin/stdout):
  stdin:  SPEAK:<text>   |   STOP   |   QUIT
  stdout: SPEAKING       |   DONE   |   ERROR:<msg>
"""

import os
import sys
import threading
import wave
import io


def emit(line: str) -> None:
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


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
                emit(f"ERROR:Piper load failed ({exc}), falling back to Windows SAPI voice.")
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
        emit("SPEAKING")
        if self._piper is not None:
            try:
                import numpy as np
                import sounddevice as sd
                buf = io.BytesIO()
                with wave.open(buf, "wb") as wf:
                    self._piper.synthesize(text, wf)
                if self._stop.is_set():
                    emit("DONE")
                    return
                buf.seek(0)
                with wave.open(buf, "rb") as wf:
                    sr = wf.getframerate()
                    pcm = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16).astype(np.float32) / 32768.0
                sd.play(pcm, samplerate=sr, blocking=False)
                while sd.get_stream() is not None and sd.get_stream().active:
                    if self._stop.wait(0.05):
                        sd.stop()
                        break
                emit("DONE")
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
            )
            while proc.poll() is None:
                if self._stop.wait(0.05):
                    proc.terminate()
                    break
        except Exception as exc:
            emit(f"ERROR:Local TTS failed: {exc}")
        emit("DONE")


def main() -> None:
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass
    engine = TtsEngine()
    worker = None
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        if line == "QUIT":
            engine.stop()
            break
        if line == "STOP":
            engine.stop()
            continue
        if line.startswith("SPEAK:"):
            engine.stop()
            msg = line[6:].strip()
            worker = threading.Thread(target=engine.speak, args=(msg,), daemon=True)
            worker.start()


if __name__ == "__main__":
    main()
