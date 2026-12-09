# paradee

## What it is

paradee serves Paradee v1.2, an English text-to-speech model in int8 ONNX, under the model name `paradee-v1.2`. It runs on the CPU and uses no video memory. server.py is a small HTTP server built on the Python standard library. The model ships inside the paradee package, so this engine has no model folder.

## How to install

Make a virtual environment for this engine, then install the pinned requirements:

    uv pip install -r requirements.txt

The requirements include the spaCy en-core-web-sm model.

## How Cogitator starts it

Cogitator launches server.py with `--port ${PORT}` and `--threads N`, where N is the number of CPU threads and defaults to 2. Cogitator routes no requests to the engine until GET /health answers. The server loads the model before it opens the port, so a reply from /health means the engine is ready to serve. GET /v1/models returns the single model name. The values in angle brackets depend on the machine.

```toml
[[engines]]
id = "paradee"
uses = ["speak"]
command = "<venv python>"
args = ["engines/paradee/server.py", "--port", "${PORT}", "--threads", "2"]
port = <port>
memory_mb = <MB>
priority = <n>
idle_ttl_secs = <seconds>
startup_timeout_secs = <seconds>
gated = true
```

## What to send it

Send POST /v1/audio/speech with the JSON body `{"input": "...", "voice": "af_heart", "speed": 1.0}`. The reply is a mono WAV.

## Limits

paradee speaks only English and offers four voices, with no voice cloning. The server handles one request at a time. The figures below come from one run of the tts-roundtrip suite on Alpha, an RTX 5080 desktop. The word error rate was 0.074, measured as the share of words wrong after another model transcribed the audio. Once warm, the engine took about 0.015 times real time per input. The first call is slower.
