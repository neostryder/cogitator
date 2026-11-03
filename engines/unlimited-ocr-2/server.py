"""An OpenAI-style chat server around baidu/Unlimited-OCR-2, started by Cogitator as an engine.

Send page images in a chat message (image_url parts holding data: URLs) and the answer is the text of those pages in order, as Markdown with
tables. The text part of the message is ignored: the model only reads documents. One request runs at a time on the GPU. Set "raw": true in the
request to get the model's own block markup (with page boxes) instead of Markdown.
"""

import argparse
import base64
import json
import os
import re
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL_NAME = "unlimited-ocr-2"
DATA_URL = re.compile(r"^data:image/[a-zA-Z0-9.+-]+;base64,(.*)$", re.S)

state = {"model": None, "tokenizer": None}
gpu = threading.Lock()


def load(model_dir):
    # Loaded before the port opens so the health check only answers once the engine can serve.
    import torch
    from transformers import AutoModel, AutoTokenizer

    tokenizer = AutoTokenizer.from_pretrained(model_dir, trust_remote_code=True)
    model = AutoModel.from_pretrained(model_dir, trust_remote_code=True, use_safetensors=True, torch_dtype=torch.bfloat16).eval().cuda()
    state["model"], state["tokenizer"] = model, tokenizer


def images_in(messages):
    pages = []
    for message in messages:
        content = message.get("content")
        if not isinstance(content, list):
            continue
        for part in content:
            if part.get("type") != "image_url":
                continue
            url = (part.get("image_url") or {}).get("url", "")
            found = DATA_URL.match(url)
            if not found:
                raise ValueError("images must be sent as data: URLs")
            pages.append(base64.b64decode(found.group(1)))
    return pages


def read_pages(pages):
    with tempfile.TemporaryDirectory(prefix="uocr2-") as folder:
        paths = []
        for i, blob in enumerate(pages):
            path = os.path.join(folder, f"page_{i + 1:04d}.png")
            with open(path, "wb") as f:
                f.write(blob)
            paths.append(path)
        # save_results stays off: the model's save path evaluates model output as code to draw boxes.
        with gpu:
            return state["model"].infer_multi(state["tokenizer"], image_files=paths, output_path="", save_results=False)


BLOCK = re.compile(r"<BLOCK>(\w+)(?:<LEVEL(\d)>)?\[[^\]]*\]<FORK>")


def to_markdown(raw):
    """Turn the model's block markup into Markdown: titles become headings, runs of "a | b | c" lines become tables, page numbers go."""
    pages = []
    for page in raw.split("<PAGE>"):
        if not page.strip():
            continue
        lines = []
        parts = BLOCK.split(page)  # [lead, kind, level, text, kind, level, text, ...]
        for i in range(1, len(parts) - 2, 3):
            kind, level, text = parts[i], parts[i + 1], parts[i + 2].strip()
            if not text or kind == "page_number":
                continue
            lines.append(("#" * int(level or 1) + " " + text) if kind == "title" else text)
        out, row_run = [], 0
        for line in lines:
            if " | " in line and not line.startswith("#"):
                out.append("| " + line + " |")
                row_run += 1
                if row_run == 1:
                    out.append("|" + " --- |" * (line.count(" | ") + 1))
            else:
                row_run = 0
                out.append(line)
        pages.append("\n".join(out))
    return "\n\n".join(pages)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        sys.stderr.write("%s\n" % (fmt % args))

    def send_json(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/health":
            self.send_json(200 if state["model"] is not None else 503, {"status": "ok" if state["model"] is not None else "loading"})
        elif self.path == "/v1/models":
            self.send_json(200, {"object": "list", "data": [{"id": MODEL_NAME, "object": "model", "owned_by": "baidu"}]})
        else:
            self.send_json(404, {"error": {"message": "not found"}})

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            return self.send_json(404, {"error": {"message": "not found"}})
        try:
            body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
            pages = images_in(body.get("messages", []))
            if not pages:
                return self.send_json(400, {"error": {"message": "send at least one page as an image_url part", "code": "no_image"}})
            started = time.time()
            text, tokens = read_pages(pages)
            if not body.get("raw"):
                text = to_markdown(text)
        except ValueError as e:
            return self.send_json(400, {"error": {"message": str(e), "code": "bad_request"}})
        except Exception as e:  # a failed read must not take the engine down
            return self.send_json(500, {"error": {"message": f"{type(e).__name__}: {e}", "code": "read_failed"}})
        self.send_json(
            200,
            {
                "id": f"chatcmpl-{int(started * 1000)}",
                "object": "chat.completion",
                "created": int(started),
                "model": MODEL_NAME,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 0, "completion_tokens": tokens, "total_tokens": tokens},
            },
        )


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
