//! The MCP surface: a stdio server whose tools are thin calls to the gateway, so an agent can do exactly what any other client can.
//! A model install is requested here but approved only by the owner (through the CLI or the management API).

use crate::client::Gateway;
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROTOCOL: &str = "2025-06-18";

pub fn tools() -> Value {
    let model = json!({"type": "string", "description": "A model id or a role name such as describe or embed."});
    json!([
        {"name": "cogitator_models", "description": "List the models and roles this host serves and whether each is loaded.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_status", "description": "Check whether a model or role can serve right now without waiting: idle, loadable, or busy.",
         "inputSchema": {"type": "object", "properties": {"model": model}, "required": ["model"]}},
        {"name": "cogitator_load", "description": "Load a model or role now so the next request is fast. Fails with deferred or busy when the memory is taken.",
         "inputSchema": {"type": "object", "properties": {"model": model}, "required": ["model"]}},
        {"name": "cogitator_chat", "description": "Run a chat completion on a local model. Pass json_schema to get output that matches a schema.",
         "inputSchema": {"type": "object", "properties": {
            "model": model,
            "prompt": {"type": "string", "description": "The user message."},
            "system": {"type": "string", "description": "An optional system message."},
            "json_schema": {"type": "object", "description": "An optional JSON Schema the reply must follow."},
            "max_tokens": {"type": "integer"},
            "temperature": {"type": "number"},
            "thinking": {"type": "boolean", "description": "Let the model reason first. Off by default."}
         }, "required": ["model", "prompt"]}},
        {"name": "cogitator_embed", "description": "Embed one or more texts and return the vectors.",
         "inputSchema": {"type": "object", "properties": {"model": model, "input": {"type": "array", "items": {"type": "string"}}}, "required": ["model", "input"]}},
        {"name": "cogitator_transcribe", "description": "Transcribe an audio file that this machine can read.",
         "inputSchema": {"type": "object", "properties": {"model": model, "path": {"type": "string"}, "language": {"type": "string"}}, "required": ["model", "path"]}},
        {"name": "cogitator_catalog", "description": "List the pinned models that can be installed.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_request_install", "description": "Ask the owner to install a catalog model. Nothing downloads until the owner approves.",
         "inputSchema": {"type": "object", "properties": {"catalog_id": {"type": "string"}}, "required": ["catalog_id"]}},
        {"name": "cogitator_installs", "description": "List install requests and their status.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_ledger", "description": "Show the memory budget and what is loaded (needs a manage key).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_yield", "description": "Unload every idle model to free the GPU (needs a manage key).",
         "inputSchema": {"type": "object", "properties": {}}}
    ])
}

fn arg<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args.get(name).and_then(Value::as_str).ok_or_else(|| anyhow!("missing argument {name}"))
}

pub async fn call(gw: &Gateway, name: &str, args: &Value) -> Result<Value> {
    match name {
        "cogitator_models" => gw.get("/v1/models").await,
        "cogitator_status" => gw.get(&format!("/v1/cogitator/load?model={}", arg(args, "model")?)).await,
        "cogitator_load" => gw.post("/v1/cogitator/ensure", &json!({"model": arg(args, "model")?})).await,
        "cogitator_chat" => {
            let mut messages = Vec::new();
            if let Some(sys) = args.get("system").and_then(Value::as_str) {
                messages.push(json!({"role": "system", "content": sys}));
            }
            messages.push(json!({"role": "user", "content": arg(args, "prompt")?}));
            let mut body = json!({
                "model": arg(args, "model")?,
                "messages": messages,
                "chat_template_kwargs": {"enable_thinking": args.get("thinking").and_then(Value::as_bool).unwrap_or(false)},
            });
            for key in ["max_tokens", "temperature"] {
                if let Some(v) = args.get(key) {
                    body[key] = v.clone();
                }
            }
            if let Some(schema) = args.get("json_schema") {
                body["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "reply", "strict": true, "schema": schema}});
            }
            let out = gw.post("/v1/chat/completions", &body).await?;
            Ok(json!({
                "text": out["choices"][0]["message"]["content"],
                "served_by": out["x_cogitator_model"],
                "usage": out["usage"],
            }))
        }
        "cogitator_embed" => {
            let out = gw.post("/v1/embeddings", &json!({"model": arg(args, "model")?, "input": args.get("input")})).await?;
            let vectors = out["data"].as_array().map(|d| d.iter().map(|e| e["embedding"].clone()).collect::<Vec<_>>());
            Ok(json!({"served_by": out["x_cogitator_model"], "vectors": vectors}))
        }
        "cogitator_transcribe" => {
            let path = arg(args, "path")?;
            let bytes = std::fs::read(path).with_context(|| format!("reading {path}"))?;
            let file_name = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "audio".into());
            let mut form = reqwest::multipart::Form::new()
                .part("file", reqwest::multipart::Part::bytes(bytes).file_name(file_name))
                .text("model", arg(args, "model")?.to_string());
            if let Some(lang) = args.get("language").and_then(Value::as_str) {
                form = form.text("language", lang.to_string());
            }
            gw.post_form("/v1/audio/transcriptions", form).await
        }
        "cogitator_catalog" => gw.get("/v1/cogitator/catalog").await,
        "cogitator_request_install" => gw.post("/v1/cogitator/installs", &json!({"catalog_id": arg(args, "catalog_id")?})).await,
        "cogitator_installs" => gw.get("/v1/cogitator/installs").await,
        "cogitator_ledger" => gw.get("/api/v1/ledger").await,
        "cogitator_yield" => gw.post("/api/v1/yield", &json!({})).await,
        other => Err(anyhow!("unknown tool {other}")),
    }
}

/// Handles one JSON-RPC message; returns the response to write, if the message wants one.
pub async fn handle(gw: &Gateway, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let reply = |result: Value| id.clone().map(|id| json!({"jsonrpc": "2.0", "id": id, "result": result}));
    match method {
        "initialize" => reply(json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "cogitator", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Cogitator serves local models. Prefer roles (describe, embed) over model ids. Installs need the owner's approval.",
        })),
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({"tools": tools()})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = match call(gw, name, &args).await {
                Ok(v) => json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]}),
                Err(e) => json!({"isError": true, "content": [{"type": "text", "text": e.to_string()}]}),
            };
            reply(result)
        }
        _ if id.is_some() => Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {method}")}})),
        _ => None,
    }
}

/// Serves MCP over stdin and stdout, one JSON message per line.
pub async fn serve(gw: Gateway) -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(resp) = handle(&gw, &msg).await {
            out.write_all(serde_json::to_string(&resp)?.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}
