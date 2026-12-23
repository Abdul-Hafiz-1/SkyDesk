# Troubleshooting

## Parakeet does not start
1. Verify packages: `pip show onnx-asr onnxruntime sounddevice numpy`
2. Confirm `scripts\parakeet_stt.py` exists (or `%LOCALAPPDATA%\SkyDesk\parakeet_stt.py`).
3. List microphones: `python scripts\parakeet_stt.py --list-devices`
4. Fallback anytime via **Settings → Speech-to-text → Windows Speech**.

## "429 Rate Limit / COOLDOWN" in Settings
The free-tier RPM/TPM/RPD limit was reached. SkyDesk automatically places that provider on cooldown (60 s for 429) and falls back to the next eligible free provider or local-only mode. No paid endpoint is ever called.

## Tier 2 Visual Automation says Gemini key required
Free screen vision uses **Google AI Studio (`GOOGLE_API_KEY`)**. Add a free key in **Settings → Optional Gemini free key (for Tier 2 screen vision)** (or switch primary provider to Gemini).

## Assistant stops speaking or clicking
Press **double-`Esc`** (unfocused) or click the circular **Stop (`■`)** button on the pill. That engages the global kill latch and clears any queued virtual cursor commands. Submitting a new explicit command resets the latch.

## Resetting Settings
Delete `%LOCALAPPDATA%\SkyDesk\settings.json` (SkyDesk will recreate defaults on next launch).
