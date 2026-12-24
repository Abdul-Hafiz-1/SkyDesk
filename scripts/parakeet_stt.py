"""
Fast, accurate offline Speech-to-Text for SkyDesk using NVIDIA Parakeet TDT 0.6B v2 (INT8 ONNX)
via `onnx-asr` + `sounddevice`. Optimized for CPU-only laptops (e.g. Intel i7-1185G7, 24 GB RAM).

Protocol (stdout, UTF-8, line-buffered):
  STATUS:<message>   Progress message (e.g. loading model)
  READY              Microphone open and listening
  TEXT:<words>       Finalized utterance transcription
  ERROR:<message>    Fatal error
"""

import argparse
import collections
import json
import sys
import time
import numpy as np

SAMPLE_RATE = 16000
BLOCK_MS = 50
BLOCK_SAMPLES = SAMPLE_RATE * BLOCK_MS // 1000
PRE_ROLL_BLOCKS = 6         # 300 ms before speech starts (prevents clipped first words)
END_SILENCE_BLOCKS = 11     # 550 ms silence finishes an utterance quickly
MIN_SPEECH_BLOCKS = 4       # 200 ms minimum speech burst
MAX_UTTERANCE_SECS = 18.0
ENERGY_THRESHOLD = 0.012    # Adaptive noise floor adjusts above this


def emit(line: str) -> None:
    try:
        sys.stdout.write(line + "\n")
        sys.stdout.flush()
    except Exception:
        pass


def main() -> None:
    try:
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    except Exception:
        pass

    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--list-devices", action="store_true")
    parser.add_argument("--device", type=int, default=None)
    args, _ = parser.parse_known_args()

    if args.list_devices:
        try:
            import sounddevice as sd
            devs = []
            for idx, d in enumerate(sd.query_devices()):
                if d.get("max_input_channels", 0) > 0:
                    devs.append({"index": idx, "name": d.get("name", f"Input {idx}")})
            sys.stdout.write(json.dumps(devs) + "\n")
        except Exception as exc:
            sys.stdout.write(json.dumps({"error": str(exc)}) + "\n")
        return

    emit("STATUS:Loading Parakeet TDT 0.6B (INT8 CPU)…")
    try:
        import onnx_asr
        import sounddevice as sd
    except Exception as exc:
        emit(f"ERROR:Missing Python package ({exc}). Run: pip install \"onnx-asr[cpu,hub]\" sounddevice")
        return

    try:
        model = onnx_asr.load_model("nemo-parakeet-tdt-0.6b-v2", quantization="int8")
    except Exception as exc:
        emit(f"ERROR:Could not load Parakeet model: {exc}")
        return

    pre_roll = collections.deque(maxlen=PRE_ROLL_BLOCKS)
    voiced = []
    speaking = False
    silence_blocks = 0
    noise_floor = 0.004
    max_blocks = int(MAX_UTTERANCE_SECS * 1000 / BLOCK_MS)
    last_level_ts = 0.0

    try:
        stream_kwargs = dict(samplerate=SAMPLE_RATE, channels=1, dtype="float32", blocksize=BLOCK_SAMPLES)
        if args.device is not None:
            stream_kwargs["device"] = args.device
        with sd.InputStream(**stream_kwargs) as stream:
            emit("READY")
            while True:
                data, _overflow = stream.read(BLOCK_SAMPLES)
                chunk = data[:, 0].copy()
                rms = float(np.sqrt(np.mean(chunk * chunk)))
                now_ts = time.monotonic()
                if now_ts - last_level_ts >= 0.085:
                    # Normalized perceptual mic level (0..1) for real audio-reactive orb animation.
                    norm_lvl = min(1.0, max(0.0, (rms - noise_floor) / 0.08))
                    emit(f"LEVEL:{norm_lvl:.3f}")
                    last_level_ts = now_ts

                thresh = max(ENERGY_THRESHOLD, noise_floor * 3.2)
                is_voice = rms >= thresh

                if not speaking:
                    noise_floor = noise_floor * 0.96 + min(rms, 0.015) * 0.04
                    pre_roll.append(chunk)
                    if is_voice:
                        speaking = True
                        silence_blocks = 0
                        voiced = list(pre_roll)
                        pre_roll.clear()
                else:
                    voiced.append(chunk)
                    if is_voice:
                        silence_blocks = 0
                    else:
                        silence_blocks += 1

                    if silence_blocks >= END_SILENCE_BLOCKS or len(voiced) >= max_blocks:
                        if len(voiced) >= MIN_SPEECH_BLOCKS + silence_blocks:
                            audio = np.concatenate(voiced).astype(np.float32)
                            t0 = time.perf_counter()
                            try:
                                result = model.recognize(audio, sample_rate=SAMPLE_RATE)
                                text = (result if isinstance(result, str) else str(result)).strip()
                                if text:
                                    ms = int((time.perf_counter() - t0) * 1000)
                                    emit(f"STATUS:Parakeet heard in {ms} ms")
                                    emit(f"TEXT:{text}")
                            except Exception as rec_err:
                                emit(f"STATUS:Recognition error: {rec_err}")
                        voiced = []
                        speaking = False
                        silence_blocks = 0
    except Exception as exc:
        emit(f"ERROR:Microphone stream failed: {exc}")


if __name__ == "__main__":
    main()
