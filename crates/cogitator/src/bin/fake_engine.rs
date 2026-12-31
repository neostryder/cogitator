//! A stand-in engine for tests: health, chat (plain and streamed), embeddings, and enough of ComfyUI's and stable-diffusion.cpp's
//! APIs to run a job, on one port.

use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use futures_util::stream;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    port: u16,
    #[arg(long, default_value_t = 0)]
    startup_delay_ms: u64,
    #[arg(long, default_value = "fake")]
    name: String,
    /// Exit the process on the first chat request, to imitate an engine that crashes mid-request.
    #[arg(long)]
    crash_on_chat: bool,
    /// Report busy on /load and answer 503 to chat, like a GPU service that has stepped aside.
    #[arg(long)]
    busy: bool,
    /// Report busy for this many seconds after start, then ready, like a GPU service whose card has just been freed.
    #[arg(long, default_value_t = 0)]
    busy_secs: u64,
    /// Answer every chat request with a 500, like an engine that cannot serve what it was sent.
    #[arg(long)]
    error_on_chat: bool,
    /// Answer every chat request with this text (backslash-n is a newline) instead of "hello".
    #[arg(long)]
    reply: Option<String>,
}

#[derive(Clone)]
struct Fake {
    name: String,
    crash: bool,
    busy: Arc<AtomicBool>,
    error: bool,
    reply: Option<String>,
}

#[tokio::main]
async fn main() {
    // The real ComfyUI's command line (`main.py --listen ...`) is also handed to this binary in the media tests, so only the
    // flags this binary knows are parsed; the rest is served back from /argv for a test to read.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = Args::parse_from(std::iter::once("fake_engine".to_string()).chain(known_flags(&argv)));
    tokio::time::sleep(Duration::from_millis(args.startup_delay_ms)).await;
    let busy = Arc::new(AtomicBool::new(args.busy || args.busy_secs > 0));
    if args.busy_secs > 0 && !args.busy {
        let clear = busy.clone();
        let secs = args.busy_secs;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(secs)).await;
            clear.store(false, Ordering::SeqCst);
        });
    }
    let app = Router::new()
        .route("/health", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/embeddings", post(embeddings))
        .route("/v1/audio/transcriptions", post(transcribe))
        .route("/v1/images/edits", post(image_edit))
        .route("/whoami", get(whoami))
        .route("/load", get(load))
        .route("/classify", post(classify))
        .with_state(Fake { name: args.name, crash: args.crash_on_chat, busy, error: args.error_on_chat, reply: args.reply.map(|r| r.replace("\\n", "\n")) })
        .merge(comfy_routes(argv))
        .merge(sd_routes());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await.expect("bind");
    axum::serve(listener, app).await.expect("serve");
}

/// The arguments this binary parses, with everything else dropped: `--port N`, `--startup-delay-ms N`, `--name S`, and the two switches.
fn known_flags(argv: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--port" | "--startup-delay-ms" | "--name" | "--reply" | "--busy-secs" if i + 1 < argv.len() => {
                kept.extend([argv[i].clone(), argv[i + 1].clone()]);
                i += 1;
            }
            "--crash-on-chat" | "--busy" | "--error-on-chat" => kept.push(argv[i].clone()),
            _ => {}
        }
        i += 1;
    }
    kept
}

async fn chat(State(Fake { name, crash, busy, error, reply }): State<Fake>, Json(body): Json<Value>) -> Response {
    if crash {
        std::process::exit(1);
    }
    if error {
        return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "the engine cannot serve this"}))).into_response();
    }
    if busy.load(Ordering::SeqCst) {
        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "busy"}))).into_response();
    }
    if let Some(ms) = body.get("sleep_ms").and_then(Value::as_u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    let model = body.get("model").cloned().unwrap_or(Value::Null);
    if body.get("stream").and_then(Value::as_bool) == Some(true) {
        let chunks: Vec<Result<Event, std::convert::Infallible>> = ["one ", "two ", "three"]
            .iter()
            .map(|w| Ok(Event::default().data(json!({"choices": [{"delta": {"content": w}}]}).to_string())))
            .chain(std::iter::once(Ok(Event::default().data("[DONE]"))))
            .collect();
        let delay = body.get("stream_delay_ms").and_then(Value::as_u64).unwrap_or(40);
        let slow = stream::unfold(chunks.into_iter(), move |mut it| async move {
            let next = it.next()?;
            tokio::time::sleep(Duration::from_millis(delay)).await;
            Some((next, it))
        });
        return Sse::new(slow).into_response();
    }
    Json(json!({"model": model, "served_by": name, "choices": [{"message": {"role": "assistant", "content": reply.as_deref().unwrap_or("hello")}}]}))
        .into_response()
}

/// The load gate's answer: busy with a reason, or free.
async fn load(State(Fake { busy, .. }): State<Fake>) -> Json<Value> {
    if busy.load(Ordering::SeqCst) {
        Json(json!({"busy": true, "ready": false, "reasons": ["video memory over 80%"]}))
    } else {
        Json(json!({"busy": false, "ready": true, "reasons": []}))
    }
}

/// What the process was started with, so a test can check the working folder and the environment reach it.
async fn whoami(State(Fake { name, .. }): State<Fake>) -> Json<Value> {
    Json(json!({
        "served_by": name,
        "cwd": std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
        "mark": std::env::var("FAKE_MARK").ok(),
    }))
}

/// A service whose requests carry no `model` field, like a text classifier.
async fn classify(State(Fake { name, .. }): State<Fake>, axum::extract::RawQuery(query): axum::extract::RawQuery, Json(body): Json<Value>) -> Json<Value> {
    Json(json!({"served_by": name, "query": query, "label": "safe", "text": body.get("text")}))
}

async fn transcribe(State(Fake { name, .. }): State<Fake>, body: axum::body::Bytes) -> Json<Value> {
    Json(json!({"served_by": name, "text": "hello from audio", "bytes": body.len()}))
}

async fn image_edit(mut form: axum::extract::Multipart) -> Json<Value> {
    let mut fields = serde_json::Map::new();
    while let Some(field) = form.next_field().await.unwrap() {
        let name = field.name().unwrap().to_string();
        fields.insert(name, json!(field.text().await.unwrap()));
    }
    Json(Value::Object(fields))
}

/// The two prefixes EmbeddingGemma 2 is trained with. The stand-in strips them before counting, the way the real model reads them as instructions, and refuses the role when an input arrives without one.
const GEMMA_PREFIXES: [&str; 2] = ["task: search result | query: ", "title: none | text: "];

async fn embeddings(State(Fake { name, .. }): State<Fake>, Json(body): Json<Value>) -> Response {
    let inputs = body["input"].as_array().cloned().unwrap_or_else(|| vec![body["input"].clone()]);
    let wants_prefix = body["model"] == "embed-gemma2";
    let texts: Vec<String> = inputs.iter().map(|input| input.as_str().unwrap_or_default().to_string()).collect();
    if wants_prefix && texts.iter().any(|text| !GEMMA_PREFIXES.iter().any(|prefix| text.starts_with(prefix))) {
        return (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error": {"message": "embed-gemma2 input needs a query or document prefix"}}))).into_response();
    }
    let data: Vec<_> = texts.iter().enumerate().map(|(index, input)| {
        let mut vector = [0_u32; 26];
        let bare = GEMMA_PREFIXES.iter().find_map(|prefix| input.strip_prefix(prefix)).unwrap_or(input);
        for byte in bare.to_ascii_lowercase().bytes().filter(u8::is_ascii_lowercase) {
            vector[(byte - b'a') as usize] += 1;
        }
        json!({"index": index, "embedding": vector})
    }).collect();
    Json(json!({"model": body.get("model"), "served_by": name, "data": data})).into_response()
}

/// One job in the pretend ComfyUI. A prompt containing "slow" takes three seconds (long enough to cancel), one containing
/// "boom" fails, and a graph naming any model but the Klein file is refused, like the real thing.
struct ComfyJob {
    client: Option<String>,
    started: Instant,
    run_for: Duration,
    fail: bool,
    interrupted: bool,
    deleted: bool,
    prefix: String,
}

impl ComfyJob {
    fn finished(&self) -> bool {
        !self.deleted && (self.interrupted || self.started.elapsed() >= self.run_for)
    }
}

#[derive(Clone, Default)]
struct Comfy {
    jobs: Arc<Mutex<HashMap<String, ComfyJob>>>,
    next: Arc<AtomicU64>,
    freed: Arc<AtomicU64>,
}

fn comfy_routes(argv: Vec<String>) -> Router {
    Router::new()
        .route("/argv", get(move || async move { Json(json!({"args": argv})) }))
        .route("/system_stats", get(|| async { Json(json!({"system": {"comfyui_version": "fake-0.0"}, "devices": []})) }))
        .route("/prompt", post(comfy_prompt))
        .route("/history/{id}", get(comfy_history))
        .route("/view", get(comfy_view))
        .route("/queue", get(comfy_queue).post(comfy_queue_delete))
        .route("/interrupt", post(comfy_interrupt))
        .route("/free", post(comfy_free))
        .route("/freed", get(comfy_freed))
        .with_state(Comfy::default())
}

async fn comfy_prompt(State(c): State<Comfy>, Json(body): Json<Value>) -> Response {
    let graph = &body["prompt"];
    let unet = graph["unet"]["inputs"]["unet_name"].as_str().unwrap_or("");
    if unet != "flux-2-klein-4b.safetensors" {
        let refusal = json!({
            "error": {"message": "Prompt outputs failed validation", "details": ""},
            "node_errors": {"unet": {"errors": [{"message": "Value not in list", "details": format!("unet_name: '{unet}' not in the model list")}]}},
        });
        return (axum::http::StatusCode::BAD_REQUEST, Json(refusal)).into_response();
    }
    let text = graph["pos"]["inputs"]["text"].as_str().unwrap_or("");
    let id = format!("p{}", c.next.fetch_add(1, Ordering::SeqCst));
    let job = ComfyJob {
        client: body["client_id"].as_str().map(str::to_string),
        started: Instant::now(),
        run_for: Duration::from_millis(if text.contains("slow") { 3000 } else { 100 }),
        fail: text.contains("boom"),
        interrupted: false,
        deleted: false,
        prefix: graph["save"]["inputs"]["filename_prefix"].as_str().unwrap_or("fake").to_string(),
    };
    c.jobs.lock().unwrap().insert(id.clone(), job);
    Json(json!({"prompt_id": id, "number": 0, "node_errors": {}})).into_response()
}

async fn comfy_history(State(c): State<Comfy>, axum::extract::Path(id): axum::extract::Path<String>) -> Json<Value> {
    let jobs = c.jobs.lock().unwrap();
    let Some(job) = jobs.get(&id).filter(|j| j.finished()) else { return Json(json!({})) };
    if job.interrupted || job.fail {
        let (kind, text) = if job.interrupted { ("InterruptProcessingException", "Processing interrupted") } else { ("OutOfMemoryError", "CUDA out of memory") };
        return Json(json!({id: {"status": {"completed": false, "status_str": "error", "messages": [["execution_error", {"exception_type": kind, "exception_message": text}]]}, "outputs": {}}}));
    }
    let (subfolder, stem) = job.prefix.rsplit_once('/').unwrap_or(("", job.prefix.as_str()));
    let image = json!({"filename": format!("{stem}_00001_.png"), "subfolder": subfolder, "type": "output"});
    Json(json!({id: {"status": {"completed": true, "status_str": "success", "messages": []}, "outputs": {"save": {"images": [image]}}}}))
}

async fn comfy_view(axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Response {
    let mut bytes = b"\x89PNG\r\n\x1a\nfake image ".to_vec();
    bytes.extend_from_slice(q.get("filename").map(String::as_bytes).unwrap_or(b""));
    bytes.into_response()
}

async fn comfy_queue(State(c): State<Comfy>) -> Json<Value> {
    let jobs = c.jobs.lock().unwrap();
    let running: Vec<Value> = jobs.iter().filter(|(_, j)| !j.deleted && !j.finished()).map(|(id, job)| json!([0, id, {}, {"client_id": job.client}, []])).collect();
    Json(json!({"queue_running": running, "queue_pending": []}))
}

async fn comfy_queue_delete(State(c): State<Comfy>, Json(body): Json<Value>) {
    let mut jobs = c.jobs.lock().unwrap();
    for id in body["delete"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if let Some(job) = jobs.get_mut(id).filter(|j| !j.finished()) {
            job.deleted = true;
        }
    }
}

async fn comfy_interrupt(State(c): State<Comfy>) {
    for job in c.jobs.lock().unwrap().values_mut().filter(|j| !j.deleted && !j.finished()) {
        job.interrupted = true;
    }
}

async fn comfy_free(State(c): State<Comfy>) {
    c.freed.fetch_add(1, Ordering::SeqCst);
}

async fn comfy_freed(State(c): State<Comfy>) -> Json<Value> {
    Json(json!({"count": c.freed.load(Ordering::SeqCst)}))
}

/// One job in the pretend stable-diffusion.cpp server. A prompt containing "slow" takes three seconds (long enough to cancel)
/// and one containing "boom" fails, the same words the pretend ComfyUI answers to.
struct SdJob {
    kind: String,
    started: Instant,
    run_for: Duration,
    fail: bool,
    cancelled: bool,
    body: Value,
}

impl SdJob {
    fn status(&self) -> &'static str {
        if self.cancelled {
            "cancelled"
        } else if self.started.elapsed() < self.run_for {
            "generating"
        } else if self.fail {
            "failed"
        } else {
            "completed"
        }
    }
}

#[derive(Clone, Default)]
struct Sd {
    jobs: Arc<Mutex<HashMap<String, SdJob>>>,
    next: Arc<AtomicU64>,
}

fn sd_routes() -> Router {
    Router::new()
        .route("/sdcpp/v1/capabilities", get(|| async { Json(json!({"current_mode": "img_gen", "supported_modes": ["img_gen", "vid_gen"]})) }))
        .route("/sdcpp/v1/img_gen", post(|state: State<Sd>, body: Json<Value>| sd_submit(state, body, "img_gen")))
        .route("/sdcpp/v1/vid_gen", post(|state: State<Sd>, body: Json<Value>| sd_submit(state, body, "vid_gen")))
        .route("/sdcpp/v1/jobs/{id}", get(sd_job))
        .route("/sdcpp/v1/jobs/{id}/cancel", post(sd_cancel))
        .route("/sdcpp/v1/last", get(sd_last))
        .with_state(Sd::default())
}

async fn sd_submit(State(c): State<Sd>, Json(body): Json<Value>, kind: &str) -> Response {
    let Some(prompt) = body["prompt"].as_str().filter(|p| !p.is_empty()) else {
        return (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error": "prompt is required"}))).into_response();
    };
    let id = format!("job_{}", c.next.fetch_add(1, Ordering::SeqCst));
    let job = SdJob {
        kind: kind.to_string(),
        started: Instant::now(),
        run_for: Duration::from_millis(if prompt.contains("slow") { 3000 } else { 100 }),
        fail: prompt.contains("boom"),
        cancelled: false,
        body,
    };
    c.jobs.lock().unwrap().insert(id.clone(), job);
    (axum::http::StatusCode::ACCEPTED, Json(json!({"id": id, "kind": kind, "status": "queued", "created": 0, "poll_url": format!("/sdcpp/v1/jobs/{id}")}))).into_response()
}

async fn sd_job(State(c): State<Sd>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    use base64::Engine as _;
    let jobs = c.jobs.lock().unwrap();
    let Some(job) = jobs.get(&id) else { return (axum::http::StatusCode::NOT_FOUND, Json(json!({"error": "no such job"}))).into_response() };
    let status = job.status();
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG fake sd image");
    let clip = base64::engine::general_purpose::STANDARD.encode(b"fake webm");
    let result = match (status, job.kind.as_str()) {
        ("completed", "img_gen") => json!({"output_format": "png", "images": [{"index": 0, "b64_json": png}]}),
        ("completed", _) => json!({"output_format": "webm", "mime_type": "video/webm", "fps": 16, "frame_count": 33, "b64_json": clip}),
        _ => Value::Null,
    };
    let error = match status {
        "failed" => json!({"code": "generation_failed", "message": "out of memory"}),
        "cancelled" => json!({"code": "cancelled", "message": "job cancelled by client"}),
        _ => Value::Null,
    };
    Json(json!({"id": id, "kind": job.kind, "status": status, "queue_position": 0, "result": result, "error": error})).into_response()
}

async fn sd_cancel(State(c): State<Sd>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    let mut jobs = c.jobs.lock().unwrap();
    let Some(job) = jobs.get_mut(&id) else { return (axum::http::StatusCode::NOT_FOUND, Json(json!({"error": "no such job"}))).into_response() };
    if job.status() == "generating" {
        job.cancelled = true;
    }
    Json(json!({"id": id, "status": job.status(), "cancel_requested": true})).into_response()
}

/// The body of the newest job, so a test can check what was sent.
async fn sd_last(State(c): State<Sd>) -> Json<Value> {
    let jobs = c.jobs.lock().unwrap();
    let last = jobs.iter().max_by_key(|(id, _)| id.trim_start_matches("job_").parse::<u64>().unwrap_or(0));
    Json(last.map(|(_, j)| json!({"kind": j.kind, "body": j.body})).unwrap_or(Value::Null))
}
