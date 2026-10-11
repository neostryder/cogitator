//! A stand-in engine for tests: health, chat (plain and streamed) and embeddings on one port.

use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use futures_util::stream;
use serde_json::{Value, json};
use std::time::Duration;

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
}

#[derive(Clone)]
struct Fake {
    name: String,
    crash: bool,
    busy: bool,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    tokio::time::sleep(Duration::from_millis(args.startup_delay_ms)).await;
    let app = Router::new()
        .route("/health", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/embeddings", post(embeddings))
        .route("/v1/audio/transcriptions", post(transcribe))
        .route("/whoami", get(whoami))
        .route("/load", get(load))
        .route("/classify", post(classify))
        .with_state(Fake { name: args.name, crash: args.crash_on_chat, busy: args.busy });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await.expect("bind");
    axum::serve(listener, app).await.expect("serve");
}

async fn chat(State(Fake { name, crash, busy }): State<Fake>, Json(body): Json<Value>) -> Response {
    if crash {
        std::process::exit(1);
    }
    if busy {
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
        let slow = stream::unfold(chunks.into_iter(), |mut it| async move {
            let next = it.next()?;
            tokio::time::sleep(Duration::from_millis(40)).await;
            Some((next, it))
        });
        return Sse::new(slow).into_response();
    }
    Json(json!({"model": model, "served_by": name, "choices": [{"message": {"role": "assistant", "content": "hello"}}]}))
        .into_response()
}

/// The load gate's answer: busy with a reason, or free.
async fn load(State(Fake { busy, .. }): State<Fake>) -> Json<Value> {
    if busy {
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

async fn embeddings(State(Fake { name, .. }): State<Fake>, Json(body): Json<Value>) -> Json<Value> {
    Json(json!({"model": body.get("model"), "served_by": name, "data": [{"embedding": [0.1, 0.2, 0.3]}]}))
}
