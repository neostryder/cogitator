//! The speech-to-text engine Cogitator runs for the `listen` role: it loads one model through the pinned
//! transcribe.cpp library and answers `/health` and the OpenAI-style `/v1/audio/transcriptions`.

use axum::extract::{DefaultBodyLimit, Multipart, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use cogitator::asr::Transcriber;
use cogitator::audio;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    port: u16,
    /// The folder holding transcribe.dll (or the platform's library) and its backend modules.
    #[arg(long)]
    lib: PathBuf,
    /// The GGUF model file.
    #[arg(long)]
    model: PathBuf,
    /// The longest stretch of audio given to the model in one pass; longer recordings are cut at quiet spots.
    #[arg(long, default_value_t = 300)]
    chunk_secs: u32,
    /// Label speakers. Only models that attribute speakers (MOSS-Transcribe-Diarize, Granite Speech 4.1 plus) honour it.
    #[arg(long)]
    diarize: bool,
}

#[derive(Clone)]
struct State_ {
    engine: Arc<Mutex<Transcriber>>,
    name: Arc<String>,
    chunk_secs: u32,
    diarize: bool,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let name = args.model.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let (lib, model, diarize) = (args.lib.clone(), args.model.clone(), args.diarize);
    let started = Instant::now();
    let engine = match tokio::task::spawn_blocking(move || Transcriber::open(&lib, &model, diarize)).await.expect("loader thread") {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cogitator-asr: {e}");
            std::process::exit(2);
        }
    };
    eprintln!("cogitator-asr: loaded {name} with transcribe.cpp {} in {:.1}s", engine.version(), started.elapsed().as_secs_f32());
    let state = State_ { engine: Arc::new(Mutex::new(engine)), name: Arc::new(name), chunk_secs: args.chunk_secs, diarize: args.diarize };
    let app = Router::new()
        .route("/health", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/v1/audio/transcriptions", post(transcribe))
        .layer(DefaultBodyLimit::max(1 << 30))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await.expect("bind");
    axum::serve(listener, app).await.expect("serve");
}

fn fail(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": {"code": code, "message": message}}))).into_response()
}

async fn transcribe(State(state): State<State_>, mut form: Multipart) -> Response {
    let mut file: Option<(Vec<u8>, Option<String>)> = None;
    let mut format = "json".to_string();
    loop {
        let field = match form.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return fail(StatusCode::BAD_REQUEST, "bad_form", &e.to_string()),
        };
        match field.name().unwrap_or("") {
            "file" => {
                let ext = field.file_name().and_then(|n| std::path::Path::new(n).extension()).map(|e| e.to_string_lossy().to_lowercase());
                match field.bytes().await {
                    Ok(b) => file = Some((b.to_vec(), ext)),
                    Err(e) => return fail(StatusCode::BAD_REQUEST, "bad_form", &e.to_string()),
                }
            }
            "response_format" => format = field.text().await.unwrap_or_default(),
            _ => {}
        }
    }
    let Some((bytes, ext)) = file else {
        return fail(StatusCode::BAD_REQUEST, "no_file", "the form has no file field");
    };
    let started = Instant::now();
    let engine = state.engine.clone();
    let chunk_secs = state.chunk_secs;
    let diarize = state.diarize;
    let result = tokio::task::spawn_blocking(move || {
        let pcm = audio::decode_16k_mono(bytes, ext.as_deref())?;
        let seconds = pcm.len() as f32 / audio::TARGET_RATE as f32;
        let mut guard = engine.lock().map_err(|_| "the engine is in a bad state".to_string())?;
        let mut text = String::new();
        let mut language = String::new();
        let mut warnings = Vec::new();
        let mut segments = Vec::new();
        let pieces = audio::split_quiet(&pcm, chunk_secs);
        let many = pieces.len() > 1;
        for piece in pieces {
            let offset_ms = piece.start as i64 * 1000 / audio::TARGET_RATE as i64;
            let part = guard.transcribe(&pcm[piece])?;
            segments.extend(part.segments.into_iter().map(|mut s| {
                s.start_ms += offset_ms;
                s.end_ms += offset_ms;
                s
            }));
            if !text.is_empty() && !part.text.is_empty() {
                text.push(' ');
            }
            text.push_str(part.text.trim());
            if language.is_empty() {
                language = part.language;
            }
            warnings.extend(part.warning);
        }
        if diarize && many {
            warnings.push("speaker numbers are the model's own guess and restart in each piece of a long recording".to_string());
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        Ok::<_, String>((cogitator::asr::Transcript { segments, text, language, warning }, seconds))
    })
    .await;
    let (transcript, seconds) = match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return fail(StatusCode::UNPROCESSABLE_ENTITY, "transcription_failed", &e),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "engine_error", &e.to_string()),
    };
    match format.as_str() {
        "text" => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], transcript.text).into_response(),
        "verbose_json" => Json(json!({
            "task": "transcribe",
            "model": *state.name,
            "language": transcript.language,
            "duration": seconds,
            "elapsed": started.elapsed().as_secs_f32(),
            "text": transcript.text,
            "warning": transcript.warning,
            "speakers": if state.diarize { "model-estimate" } else { "none" },
            "segments": transcript.segments.iter().map(|s| json!({
                "start": s.start_ms as f64 / 1000.0,
                "end": s.end_ms as f64 / 1000.0,
                "speaker": s.speaker,
                "text": s.text,
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        _ => {
            let mut v: Value = json!({"text": transcript.text});
            if let Some(w) = transcript.warning {
                v["warning"] = Value::String(w);
            }
            Json(v).into_response()
        }
    }
}
