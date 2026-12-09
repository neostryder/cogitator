# unlimited-ocr-2

## What it is

unlimited-ocr-2 reads page images and returns their text as Markdown, tables included. It serves baidu/Unlimited-OCR-2 in bf16 under the model name `unlimited-ocr-2`. server.py is a small HTTP server built on the Python standard library.

## How to install

Make a virtual environment for this engine, then install the pinned requirements:

    uv pip install -r requirements.txt --index-strategy unsafe-best-match

The extra option is needed because the CUDA wheels come from the PyTorch index while every other package comes from PyPI. transformers is pinned to 4.52.1, and upgrading it breaks the engine. On Windows the triton requirement installs as triton-windows.

## How Cogitator starts it

Cogitator launches server.py with `--port ${PORT}` and `--model-dir <folder>` and routes no requests to it until GET /health answers. The server loads the model before it opens the port, so a reply from /health means the engine is ready to serve. GET /v1/models returns the single model name. Cogitator loads the engine when something calls it and reclaims it once it sits idle. The values in angle brackets depend on the machine.

```toml
[[engines]]
id = "unlimited-ocr-2"
uses = ["ocr"]
command = "<venv python>"
args = ["engines/unlimited-ocr-2/server.py", "--port", "${PORT}", "--model-dir", "<model folder>"]
port = <port>
memory_mb = <MB>
priority = <n>
idle_ttl_secs = <seconds>
startup_timeout_secs = <seconds>
gated = true
```

## What to send it

Send POST /v1/chat/completions with each page as an image_url part that holds a `data:` URL. The server ignores any text part in the message and returns the text of the pages in order. Send `"raw": true` to get the model's own block markup with page boxes instead.

## Limits

The engine peaks at about 7.3 GB of video memory, of which the weights take 6.2 GB. The server handles one request at a time, and each page takes about 27 to 54 seconds. The scores below come from one run of the scanned-pages suite on Alpha, an RTX 5080 desktop. In that run this engine scored 0.986 similarity and 1.000 table F1. Tesseract scored 0.587 similarity and 0.448 table F1 on the same suite. Pick this engine for scans, phone photos, and tables that Tesseract fails on, and use a smaller vision model for clean text pages because it is faster.
