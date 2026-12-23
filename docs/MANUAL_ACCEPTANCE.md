# SkyDesk — Manual Acceptance Checklist

These scenarios require real websites, real microphone/speaker hardware, personal browser sessions, or live external free-tier API quotas. They are **NOT** automatically executed by `scripts/run_acceptance.py` and remain **NOT EXECUTED** until run interactively by the user.

| Test | Scenario | Preconditions | Steps | Expected Result | Actual Result | Status |
| --- | --- | --- | --- | --- | --- | --- |
| A | Weather follow-up | Internet access; free Groq or Gemini key configured | Ask "What's the weather in Mangaluru today?" then "What about tomorrow?" | Uses `get_weather` with `day_offset=0`, then preserves Mangaluru and calls `day_offset=1` | _Not run yet_ | NOT EXECUTED |
| B | Screen understanding | Free Gemini key OR local Ollama running with `qwen3-vl:2b` | Ask "What is currently open on my screen?" | Captures screenshot, uses vision-capable model, describes visible apps honestly | _Not run yet_ | NOT EXECUTED |
| C | Visual interaction | Windows Settings closed | Say "Open Settings and go to Personalization." | Launches Settings, verifies window, finds Personalization via UIA/vision, verifies navigation | _Not run yet_ | NOT EXECUTED |
| D | Multi-step browser | Edge/Chrome started with `--remote-debugging-port=9222` | Ask to visit a repo URL and report selected branch | Uses CDP `navigate` + `inspect`, verifies branch text from DOM | _Not run yet_ | NOT EXECUTED |
| E | Follow-up correction | Internet access | Ask a search query, say "Open the first result", then "No, I meant the second result." | Resolves index from `last_result_items` | _Not run yet_ | NOT EXECUTED |
| F | Live TTS speech | Speakers/headphones connected; TTS enabled in Settings | Ask a short question | Emits `STARTED` → audible speech → `FINISHED` (no silent failure) | _Not run yet_ | NOT EXECUTED |
| G | Barge-in interruption | Mic + speakers connected | Speak "stop" while SkyDesk is speaking | Stops playback, emits `STOPPED`, processes next turn | _Not run yet_ | NOT EXECUTED |
| H | Multi-step kill switch | Active multi-step task | Double-press `Esc` mid-task | Halts queued steps & cursor, marks task `Stopped` (not `Done`) | _Not run yet_ | NOT EXECUTED |
| I | Provider failure fallback | Two free providers configured (e.g. Groq + Gemini) | Trigger rate limit / invalid key on primary | Falls back without losing conversation history | _Not run yet_ | NOT EXECUTED |
| J | Failed action recovery | Unavailable window/control name | Ask "Click nonexistent_button_xyz" | Reports honest failure; never claims success | _Not run yet_ | NOT EXECUTED |

Environment notes template:
- Date: _YYYY-MM-DD_
- Hardware: Intel Core i7-1185G7, 24 GB RAM, Intel Iris Xe, Windows 11
- Active AI provider/model: _e.g. groq/openai/gpt-oss-20b_
- TTS backend: _sapi | piper_
