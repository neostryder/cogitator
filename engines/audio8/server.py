"""An OpenAI-style speech server around Audio8-TTS-Realistic-Air (0.6B, 23 languages), started by Cogitator as an engine.

POST /v1/audio/speech with {"input": "...", "temperature": 0.8} answers a mono 44.1 kHz WAV in the model's default voice. Voice cloning is not
exposed. One request runs at a time on the GPU.
"""

import argparse
import io
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL_NAME = "audio8-tts-realistic-air"

state = {"model": None, "processor": None, "device": None}
gpu = threading.Lock()


def load(model_dir):
    # Loaded before the port opens so the health check only answers once the engine can speak.
    import torch
    from transformers import AutoModel, AutoProcessor

    device = "cuda" if torch.cuda.is_available() else "cpu"
    dtype = torch.bfloat16 if device == "cuda" else torch.float32
    state["processor"] = AutoProcessor.from_pretrained(model_dir, trust_remote_code=True)
    state["model"] = AutoModel.from_pretrained(model_dir, trust_remote_code=True, dtype=dtype).eval().to(device)
    state["device"] = device


def speak(text, temperature):
    import soundfile as sf
    import torch

    inputs = state["processor"](text=[text], return_tensors="pt")
    inputs = {name: value.to(state["device"]) for name, value in inputs.items()}
    with gpu, torch.inference_mode():
        output = state["model"].generate(
            **inputs, max_new_tokens=1024, temperature=temperature, top_p=0.95, top_k=50, do_sample=True, return_dict_in_generate=True
        )
        waveforms, lengths = state["model"].decode_audio(output.codes)
    audio = waveforms[0, : int(lengths[0])].float().cpu().numpy()
    buf = io.BytesIO()
    sf.write(buf, audio, state["model"].config.codec_sample_rate, format="WAV", subtype="PCM_16")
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
            ready = state["model"] is not None
            self.send_json(200 if ready else 503, {"status": "ok" if ready else "loading"})
        elif self.path == "/v1/models":
            self.send_json(200, {"object": "list", "data": [{"id": MODEL_NAME, "object": "model", "owned_by": "Edge0"}]})
        else:
            self.send_json(404, {"error": {"message": "not found"}})

    def do_POST(self):
        if self.path != "/v1/audio/speech":
            return self.send_json(404, {"error": {"message": "not found"}})
        try:
            body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
            text = (body.get("input") or "").strip()
            if not text:
                return self.send_json(400, {"error": {"message": "send the text to speak as input", "code": "no_input"}})
            wav = speak(text, float(body.get("temperature", 0.8)))
        except Exception as e:  # a failed request must not take the engine down
            return self.send_json(500, {"error": {"message": f"{type(e).__name__}: {e}", "code": "speech_failed"}})
        self.send_bytes(200, wav, "audio/wav")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--model-dir", required=True)
    args = ap.parse_args()
    load(args.model_dir)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"{MODEL_NAME} ready on {args.port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
