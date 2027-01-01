//! The MCP surface: a stdio server whose tools are thin calls to the gateway, so an agent can do exactly what any other client can.
//! A model install is requested here but approved only by the owner (through the CLI or the management API).

use crate::client::{Gateway, Refusal};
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
        {"name": "cogitator_capabilities", "description": "Describe every model and media task on this host: what each takes in and gives back, the settings it accepts (with a plain-language tooltip and an advanced flag for each), and advice on how to prompt it. Read this before choosing a model or settings, and before writing an image prompt.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_media_create", "description": "Make an image from a text description on this host's image model, and return the picture inline. Read the media prompting advice from cogitator_capabilities first. Waits for the picture; a busy machine may queue the job.",
         "inputSchema": {"type": "object", "properties": {
            "model": {"type": "string", "description": "The media model name. A share key requires an explicit model."},
            "prompt": {"type": "string", "description": "What the picture shows, in plain sentences: subject, setting, light, style. No negative prompt."},
            "width": {"type": "integer", "description": "Pixels, a multiple of 16 from 256 to 2048. Default 1024."},
            "height": {"type": "integer", "description": "Pixels, a multiple of 16 from 256 to 2048. Default 1024."},
            "steps": {"type": "integer", "description": "Refinement passes, 1 to 50. Default 4."},
            "seed": {"type": "integer", "description": "Repeat a picture by reusing its seed. Omit for a new one."},
            "wait_secs": {"type": "integer", "description": "How long to wait for the picture, up to 600. Default 180. If it is not done, the job id comes back and cogitator_media_job collects it later."}
         }, "required": ["prompt"]}},
        {"name": "cogitator_media_job", "description": "Check a media job by id and return its pictures inline when it is done.",
         "inputSchema": {"type": "object", "properties": {"job_id": {"type": "string"}}, "required": ["job_id"]}},
        {"name": "cogitator_catalog", "description": "List the pinned models that can be installed.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_request_install", "description": "Ask the owner to install a catalog model. Nothing downloads until the owner approves.",
         "inputSchema": {"type": "object", "properties": {"catalog_id": {"type": "string"}}, "required": ["catalog_id"]}},
        {"name": "cogitator_installs", "description": "List install requests and their status.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_ledger", "description": "Show the memory budget and what is loaded (needs a manage key).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_yield", "description": "Unload every idle model to free the GPU (needs a manage key).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_lease_request", "description": "Borrow video memory, system memory, or both for GPU work such as image or video generation, training, or rendering. Call it before the work starts, and call cogitator_lease_release when the work is done. Cogitator unloads as many local models as needed, answers once the memory is measured free, and loads them again after the lease ends. Returns the lease with its id and the engines that were unloaded. A refusal lists the programs holding the most video memory and may name another machine with room. Needs a manage key.",
         "inputSchema": {"type": "object", "properties": {
            "holder": {"type": "string", "description": "Who is asking, as a person would recognize it. One line, 1 to 80 characters."},
            "vram_mb": {"type": "integer", "description": "Video memory needed, in MB, on top of what your program already holds. At least one of vram_mb and ram_mb must be above 0."},
            "ram_mb": {"type": "integer", "description": "System memory that must be available, in MB. At least one of vram_mb and ram_mb must be above 0."},
            "reason": {"type": "string", "description": "What the memory is for, up to 200 characters."},
            "ttl_secs": {"type": "integer", "description": "Time limit in seconds, after which the lease ends. Default 600. The host caps it, at 4 hours unless configured otherwise."},
            "wait_secs": {"type": "integer", "description": "Seconds to keep trying before the request is refused. Default 0, maximum 600. Stay near 60 unless your client allows longer tool calls."},
            "pid": {"type": "integer", "description": "Id of a process on the gateway's machine. The lease ends when that process exits, instead of when this MCP session ends."},
            "keep": {"type": "array", "items": {"type": "string"}, "description": "Ids of engines to leave loaded."},
            "outlive_session": {"type": "boolean", "description": "Set to true to keep the lease after this MCP session ends. The time limit still applies. Default false."}
         }, "required": ["holder"]}},
        {"name": "cogitator_lease_list", "description": "List the memory leases held now and the engines waiting to load again. Check it between steps of a long job: if your lease is marked wanted_back, a game started or the owner paused Cogitator, so finish the current step and release the lease. Needs a manage key.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "cogitator_lease_renew", "description": "Extend a memory lease before it expires, shrink it, or both. A lease cannot grow. Needs a manage key.",
         "inputSchema": {"type": "object", "properties": {
            "id": {"type": "string"},
            "ttl_secs": {"type": "integer", "description": "New time limit in seconds, counted from now. Default 600."},
            "vram_mb": {"type": "integer", "description": "New, smaller video memory figure in MB. The difference is given back."}
         }, "required": ["id"]}},
        {"name": "cogitator_lease_release", "description": "End a memory lease so the engines unloaded for it load again. Free the memory in your own program first, then call this. Needs a manage key.",
         "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}}
    ])
}

fn arg<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args.get(name).and_then(Value::as_str).ok_or_else(|| anyhow!("missing argument {name}"))
}

/// Accept only the characters a lease id can contain, because the id becomes part of a URL path.
fn lease_id(args: &Value) -> Result<&str> {
    let id = arg(args, "id")?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(anyhow!("that is not a lease id"));
    }
    Ok(id)
}

/// Releases every lease that belongs to this session.
pub async fn release_held(gw: &Gateway) {
    for id in gw.take_held() {
        // "Not found" means the lease has already ended, so there is nothing left to release.
        let _ = gw.post(&format!("/api/v1/lease/{id}/release"), &json!({})).await;
    }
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
        "cogitator_capabilities" => gw.get("/v1/cogitator/capabilities").await,
        "cogitator_media_create" => {
            let mut body = json!({"task": "create", "prompt": arg(args, "prompt")?});
            for key in ["model", "width", "height", "steps", "seed"] {
                if let Some(v) = args.get(key) {
                    body[key] = v.clone();
                }
            }
            let job = gw.post("/api/v1/media/jobs", &body).await?;
            let id = job["id"].as_str().ok_or_else(|| anyhow!("the gateway returned no job id"))?.to_string();
            let wait = args.get("wait_secs").and_then(Value::as_u64).unwrap_or(180).min(600);
            collect_job(gw, &id, wait).await
        }
        "cogitator_media_job" => collect_job(gw, arg(args, "job_id")?, 0).await,
        "cogitator_catalog" => gw.get("/v1/cogitator/catalog").await,
        "cogitator_request_install" => gw.post("/v1/cogitator/installs", &json!({"catalog_id": arg(args, "catalog_id")?})).await,
        "cogitator_installs" => gw.get("/v1/cogitator/installs").await,
        "cogitator_ledger" => gw.get("/api/v1/ledger").await,
        "cogitator_yield" => gw.post("/api/v1/yield", &json!({})).await,
        "cogitator_lease_request" => {
            let mut body = json!({"holder": arg(args, "holder")?});
            for key in ["vram_mb", "ram_mb", "reason", "ttl_secs", "wait_secs", "pid", "keep"] {
                if let Some(v) = args.get(key) {
                    body[key] = v.clone();
                }
            }
            let lease = gw.post("/api/v1/lease", &body).await?;
            // A lease with a process id lasts as long as that process. Any other lease belongs to this session unless
            // the request asked for it to stay.
            let tied = args.get("pid").and_then(Value::as_u64).is_some();
            if !tied && !args.get("outlive_session").and_then(Value::as_bool).unwrap_or(false)
                && let Some(id) = lease["id"].as_str()
            {
                gw.hold(id);
            }
            Ok(lease)
        }
        "cogitator_lease_list" => gw.get("/api/v1/lease").await,
        "cogitator_lease_renew" => {
            let mut body = json!({});
            for key in ["ttl_secs", "vram_mb"] {
                if let Some(v) = args.get(key) {
                    body[key] = v.clone();
                }
            }
            gw.post(&format!("/api/v1/lease/{}/renew", lease_id(args)?), &body).await
        }
        "cogitator_lease_release" => {
            let id = lease_id(args)?;
            let lease = gw.post(&format!("/api/v1/lease/{id}/release"), &json!({})).await?;
            gw.forget(id);
            Ok(lease)
        }
        other => Err(anyhow!("unknown tool {other}")),
    }
}

/// Waits up to `wait_secs` for a media job, then reports it. A finished job's pictures ride along under `_images` so the
/// reply can carry them as inline image content instead of a link the agent cannot open.
async fn collect_job(gw: &Gateway, id: &str, wait_secs: u64) -> Result<Value> {
    use base64::Engine as _;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
    let job = loop {
        let job = gw.get(&format!("/api/v1/media/jobs/{id}")).await?;
        let state = job["state"].as_str().unwrap_or("");
        if matches!(state, "done" | "failed" | "cancelled") || std::time::Instant::now() >= deadline {
            break job;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    };
    let mut images = Vec::new();
    if job["state"] == "done" {
        for file in job["files"].as_array().into_iter().flatten() {
            let (Some(url), Some(kind)) = (file["url"].as_str(), file["content_type"].as_str()) else { continue };
            if kind.starts_with("image/") {
                let (bytes, _) = gw.get_bytes(url).await?;
                images.push(json!({"data": base64::engine::general_purpose::STANDARD.encode(bytes), "mime": kind}));
            }
        }
    }
    Ok(json!({
        "job_id": id,
        "state": job["state"],
        "held_reason": job["held_reason"],
        "error": job["error"],
        "provenance": job["provenance"],
        "files": job["files"].as_array().map(|f| f.iter().map(|x| x["name"].clone()).collect::<Vec<_>>()),
        "_images": images,
    }))
}

/// Turns a tool's result into MCP content: the JSON as text, then any `_images` as image blocks.
fn content_of(mut value: Value) -> Value {
    let images = value.as_object_mut().and_then(|o| o.remove("_images")).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let mut content = vec![json!({"type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default()})];
    for img in images {
        content.push(json!({"type": "image", "data": img["data"], "mimeType": img["mime"]}));
    }
    json!({"content": content})
}

/// A failed tool call. When a gateway refusal carries more than the cause, such as who holds the memory or which
/// machine has room, the whole refusal is sent so the agent can act on it.
fn failure(e: &anyhow::Error) -> Value {
    let mut content = vec![json!({"type": "text", "text": e.to_string()})];
    if let Some(refusal) = e.downcast_ref::<Refusal>()
        && (refusal.error.get("holders").is_some() || refusal.error.get("elsewhere").is_some())
    {
        content.push(json!({"type": "text", "text": serde_json::to_string_pretty(&refusal.error).unwrap_or_default()}));
    }
    json!({"isError": true, "content": content})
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
            "instructions": "Cogitator serves local models. Prefer roles (describe, embed) over model ids. Installs need the owner's approval. Before running other work that needs the GPU on the Cogitator machine, take a lease with cogitator_lease_request, and release it with cogitator_lease_release when the work is done.",
        })),
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({"tools": tools()})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = match call(gw, name, &args).await {
                Ok(v) => content_of(v),
                Err(e) => failure(&e),
            };
            reply(result)
        }
        _ if id.is_some() => Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {method}")}})),
        _ => None,
    }
}

/// Serves MCP over stdin and stdout, one JSON message per line.
pub async fn serve(gw: Gateway) -> Result<()> {
    // The session ends when the client closes this server's input or sends it a signal.
    let served = tokio::select! {
        served = converse(&gw) => served,
        () = stopped() => Ok(()),
    };
    release_held(&gw).await;
    served
}

async fn stopped() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn converse(gw: &Gateway) -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(resp) = handle(gw, &msg).await {
            out.write_all(serde_json::to_string(&resp)?.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_ride_as_image_blocks_after_the_text() {
        let out = content_of(json!({"state": "done", "_images": [{"data": "AAAA", "mime": "image/png"}]}));
        let content = out["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert!(!content[0]["text"].as_str().unwrap().contains("_images"));
        assert_eq!((content[1]["type"].as_str(), content[1]["mimeType"].as_str()), (Some("image"), Some("image/png")));
    }

    #[test]
    fn a_plain_result_is_one_text_block() {
        assert_eq!(content_of(json!({"ok": true}))["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn the_media_and_capability_tools_are_listed() {
        let names: Vec<_> = tools().as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        for n in ["cogitator_capabilities", "cogitator_media_create", "cogitator_media_job"] {
            assert!(names.iter().any(|x| x == n), "{n} is listed");
        }
    }
}
