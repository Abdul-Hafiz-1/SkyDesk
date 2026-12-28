# SkyDesk

A free-first, low-latency Windows desktop voice assistant built with a **native Rust (`eframe`/`egui`) core** and lightweight **Python 3.11 workers** for offline speech recognition (**NVIDIA Parakeet TDT 0.6B v2 INT8 ONNX**), optional offline TTS (**Piper TTS** / Windows SAPI fallback), and **Windows UI Automation** (`pywinauto`).

## Core Philosophy

**LOCAL FIRST → FREE CLOUD WHEN USEFUL → LOCAL FALLBACK.**

No paid subscriptions, billing accounts, or credit cards are required. Paid/trial-only providers (**Cerebras**, **Grok/xAI**) are excluded from the active free waterfall.

## Key Features

- **Floating top-center HUD:** Luminous scalloped cloud-blossom orb + frosted capsule pill (`Ready` / `Listening` / dynamic shimmering task title + stop button) that stays visible and never hides itself during tasks.
- **Dedicated virtual cursor overlay:** Click-through topmost Win32 layered window rendering a rounded dark-navy pointer with a glowing white rim and expanding click ripple, using recovered logarithmic-distance + exponential ease-out timing.
- **Preserved local Parakeet STT:** `nemo-parakeet-tdt-0.6b-v2` INT8 ONNX (measured `595 ms` per 2 s utterance on `i7-1185G7`, 24 GB RAM, no GPU).
- **10-category intent router + deterministic math:** Answers arithmetic (`"what is 2 + 2"`, `"15% of 240"`) and greetings locally with zero cloud calls.
- **Three-tier Windows automation:**
  - **Tier 0:** Direct local Win32 commands (`open`, `tile N windows`, `type`, `press`, `scroll`, `volume`, `media`, `screenshot`, `show <msg>`).
  - **Tier 1:** Win32 child-control lookup + `pywinauto` UIA bridge (`scripts/uia_bridge.py`) with compact numbered JSON & validated target IDs.
  - **Tier 2:** Event-driven on-demand screenshot → free Gemini Vision → validated normalized `0–1000` coordinates → virtual cursor click.
- **Adaptive contrast subtitle pill:** Samples underlying luminance (`L = 0.299R + 0.587G + 0.114B`) with hysteresis (`±18` around `128`).
- **Strict zero-cost provider waterfall:** `Groq Free Tier (openai/gpt-oss-20b)` / `Google AI Studio Gemini Free Tier (gemini-2.5-flash)` / `OpenRouter (:free)` / `Ollama (local CPU)` with 429 cooldowns, usage counters, daily budget caps, and `4.5 s` hard timeouts.
- **Safety & privacy:** Windows DPAPI encryption for API keys, secret redaction, destructive-action confirmation gate, physical input quiet-period guard, and instant double-`Esc` kill switch.

## Download (Windows 10/11 x64)

**[Download Latest SkyDesk Release (ZIP)](https://github.com/Abdul-Hafiz-1/SkyDesk/releases/latest)** — free, portable, no Rust toolchain required!

1. Download **`SkyDesk-v*-win64.zip`** from the [Releases page](https://github.com/Abdul-Hafiz-1/SkyDesk/releases/latest) and **extract the entire folder**.
2. Double-click **`Launch-SkyDesk.bat`** (runs `Setup-SkyDesk.ps1` once automatically if free Python worker packages aren't installed yet).
3. Click the **cloud-blossom orb** to speak, or click the pill / press **`Ctrl + Space`** to expand the composer and **Settings**.

> Requires Windows 10/11 x64. Python 3.11+ is recommended for voice, UI Automation, and browser CDP workers (`winget install -e --id Python.Python.3.11`). Optional free API keys (Google AI Studio / Groq) are stored encrypted with Windows DPAPI — never required to try local commands.

## Build from Source

```powershell
cargo test -- --test-threads=1
cargo build --release
.\scripts\package_release.ps1
```

## Quick Start

Run `Launch-SkyDesk.bat` (or `target\release\skydesk.exe`), click the **cloud-blossom orb** to speak, or click the pill / press **`Ctrl + Space`** to expand the composer and settings.
