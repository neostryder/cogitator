"""An OpenAI-style speech server around Paradee v1.2, started by Cogitator as an engine.

POST /v1/audio/speech with {"input": "...", "voice": "af_heart", "speed": 1.0} answers a mono WAV. The model runs on the CPU, so it takes no video
memory. One request runs at a time.
"""

import argparse
import io
import json
import sys
import threading
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import numpy as np

MODEL_NAME = "paradee-v1.2"

state = {"tts": None}
cpu = threading.Lock()


def load(threads):
    from paradee import Paradee

    state["tts"] = Paradee(threads=threads)


def to_wav(samples, rate):
    pcm = (np.clip(np.asarray(samples, dtype=np.float32), -1.0, 1.0) * 32767).astype(np.int16)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())
    return buf.getvalue()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        sys.stderr.write("%s\n" % (fmt % args))

    def send_bytes(self, status, body, kind):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def send_json(self, status, body):
        self.send_bytes(status, json.dumps(body).encode(), "application/json")

    def do_GET(self):
        if self.path == "/health":
            ready = state["tts"] is not None
            self.send_json(200 if ready else 503, {"status": "ok" if ready else "loading"})
        elif self.path == "/v1/models":
            self.send_json(200, {"object": "list", "data": [{"id": MODEL_NAME, "object": "model", "owned_by": "sahilmahendrakar"}]})
        else:
            self.send_json(404, {"error": {"message": "not found"}})

    def do_POST(self):
        if self.path != "/v1/audio/speech":
            return self.send_json(404, {"error": {"message": "not found"}})
        try:
            from paradee import SAMPLE_RATE

            body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
            text = (body.get("input") or "").strip()
            if not text:
                return self.send_json(400, {"error": {"message": "send the text to speak as input", "code": "no_input"}})
            voice = body.get("voice") or "af_heart"
            if voice not in state["tts"].voices:
                return self.send_json(400, {"error": {"message": f"voice must be one of {', '.join(state['tts'].voices)}", "code": "bad_voice"}})
            with cpu:
                audio = state["tts"](text, speed=float(body.get("speed", 1.0)), voice=voice)
        except Exception as e:  # a failed request must not take the engine down
            return self.send_json(500, {"error": {"message": f"{type(e).__name__}: {e}", "code": "speech_failed"}})
        self.send_bytes(200, to_wav(audio, SAMPLE_RATE), "audio/wav")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--threads", type=int, default=2)
    args = ap.parse_args()
    load(args.threads)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"{MODEL_NAME} ready on {args.port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
