import asyncio
import json
import sys

sys.path.insert(0, r"C:\Users\User\Documents\Craft Anything\chatgpt\app\scripts")
import gemini_live as gl

payload = gl.build_setup_payload(None, include_vad=True)
setup = payload["setup"]
vad = setup["realtimeInputConfig"]["automaticActivityDetection"]
assert vad["silenceDurationMs"] == 500
assert vad["prefixPaddingMs"] == 30
assert vad["endOfSpeechSensitivity"] == "END_SENSITIVITY_HIGH"
assert "contextWindowCompression" in setup
assert gl.CHUNK_FRAMES == 800
assert gl.LOCAL_HANGOVER_SECS == 0.40
assert "AT MOST ONE desktop-changing action" not in gl.SYSTEM_INSTRUCTION
names = [d["name"] for d in gl.SKYDESK_TOOL_DECLARATIONS]
assert "uia_fill_form" in names
assert "browser_upload_file" in names
assert "run_batch" in names

class FakeWS:
    def __init__(self):
        self.sent = []
    async def send(self, raw):
        self.sent.append(json.loads(raw))

async def check_no_defer():
    w = gl.GeminiLiveWorker(no_audio=True)
    w.ws = FakeWS()
    w._pending_tool_calls.add("c1")
    await w.send_frame("image/jpeg", "AAAA", "Edge", 1024, 576, 0, 0, 1920, 1080, "")
    assert len(w.ws.sent) == 1, "continuous frame must stream immediately even during active tool call!"
    assert "clientContent" in w.ws.sent[0]

asyncio.run(check_no_defer())
print(f"REALTIME_UNIT_CHECK=PASS tools={len(names)}")
