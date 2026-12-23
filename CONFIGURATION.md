# Configuration

Settings are persisted automatically at `%LOCALAPPDATA%\SkyDesk\settings.json`. API keys are encrypted on disk using **Windows DPAPI** (`dpapi:<base64>`) — legacy plaintext keys are migrated automatically on first load.

## Environment Variables (`.env.example`)
- `GROQ_API_KEY` — optional free Groq API key (no credit card required).
- `GOOGLE_API_KEY` — optional free Google AI Studio key for Gemini text & Tier 2 visual automation.

Never commit `.env` or real API keys.

## Free-Tier-Only Policy (Verified 2026-12-23)
| Provider | Default Model | Notes |
| --- | --- | --- |
| `groq` | `openai/gpt-oss-20b` | Free tier (`30 RPM / 1,000 RPD / 8,000 TPM / 200,000 TPD`). No card required. Legacy `llama-3.1-8b-instant` excluded. |
| `gemini` | `gemini-2.5-flash` | Google AI Studio free tier + Tier 2 vision. No card required. Note: free-tier content may be used by Google to improve products. |
| `openrouter` | `google/gemma-4-26b-a4b-it:free` | Only `:free` suffixed models are allowed. |
| `ollama` | `qwen2.5:1.5b` | 100% offline CPU inference (`http://localhost:11434/api/chat`, `keep_alive: "30m"`). |
| `cerebras` | *Excluded* | Requires payment method ($5 / 30-day trial only). |
| `grok` (xAI) | *Excluded* | Credit-based / paid API. |

## Local-Only Mode
Enable **Settings → Local-only mode** to guarantee zero outbound network requests. Local commands, deterministic arithmetic, Parakeet STT, and offline TTS continue working normally.
