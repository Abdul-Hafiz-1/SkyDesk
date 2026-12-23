# Installation

## Prerequisites
- Windows 10 / 11 (x64)
- Rust toolchain (`rustc 1.100+` / `cargo`) — only needed if building from source
- Python 3.11+ on `PATH` (used by local Parakeet STT, optional Piper TTS, and UIA bridge)

## Python Worker Dependencies (100% Free & Open-Source)
```powershell
pip install "onnx-asr[cpu,hub]" sounddevice numpy pywinauto piper-tts websockets
```

## Build from Source
```powershell
cargo test
cargo build --release
```
Executable output: `target\release\skydesk.exe`.

## Worker Scripts
All scripts live in `scripts/` (and are mirrored into `%LOCALAPPDATA%\SkyDesk\`):
- `parakeet_stt.py` — offline NVIDIA Parakeet TDT 0.6B v2 INT8 ONNX STT (auto-downloads & caches weights on first use)
- `tts_worker.py` — offline Piper TTS (if an `.onnx` voice is placed in `%LOCALAPPDATA%\SkyDesk\voices\`) with automatic Windows SAPI fallback
- `uia_bridge.py` — Windows UI Automation (`pywinauto backend="uia"`) bridge

## Optional Local AI (Ollama CPU)
No GPU required on 24 GB RAM:
```powershell
ollama pull qwen2.5:1.5b
```
Then select **Ollama** in Settings → AI provider.
