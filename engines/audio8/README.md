# audio8

## What it is

audio8 serves Audio8-TTS-Realistic-Air under the model name `audio8-tts-realistic-air`. The model has 0.6B parameters and speaks 23 languages. server.py is a small HTTP server built on the Python standard library. It loads the model through transformers with trust_remote_code, in bf16 on CUDA or in float32 on the CPU.

## How to install

Make a virtual environment for this engine, then install the pinned requirements:

    uv pip install -r requirements.txt

The pins cover torch 2.11.0+cu128, torchaudio, transformers 4.57.6, safetensors, soundfile, and numpy. The weights take about 2.4 GB and live in a folder of their own.

## How Cogitator starts it

Cogitator launches server.py with `--port ${PORT}` and `--model-dir <folder>` and routes no requests to it until GET /health answers. The server loads the model before it opens the port, so a reply from /health means the engine is ready to serve. GET /v1/models returns the single model name. The values in angle brackets depend on the machine.

```toml
[[engines]]
id = "audio8"
uses = ["speak-hq"]
command = "<venv python>"
args = ["engines/audio8/server.py", "--port", "${PORT}", "--model-dir", "<model folder>"]
port = <port>
memory_mb = <MB>
priority = <n>
idle_ttl_secs = <seconds>
startup_timeout_secs = <seconds>
gated = true
```

## What to send it

Send POST /v1/audio/speech with the JSON body `{"input": "...", "temperature": 0.8}`. The reply is a mono 44.1 kHz WAV in the default voice.

## Limits

The server handles one request at a time and does not expose voice cloning. The figures below come from one run of the tts-roundtrip suite on Alpha, an RTX 5080 desktop. The word error rate was 0.081, measured as the share of words wrong after another model, parakeet, transcribed the audio. Generation took about 1.9 seconds per second of audio, so the engine runs slower than real time.
