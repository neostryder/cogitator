//! The one public listener. Engines stay on localhost behind it.

use crate::manager::{LoadError, Manager};
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use cogitator_core::keys::{KeyStore, Scope};
use futures_util::StreamExt;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const MAX_BODY: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub manager: Arc<Manager>,
    keys: Arc<Mutex<KeyCache>>,
}

struct KeyCache {
    path: PathBuf,
    mtime: Option<SystemTime>,
    store: KeyStore,
}

impl KeyCache {
    fn open(path: PathBuf) -> Result<Self, cogitator_core::keys::KeyError> {
        let store = KeyStore::open(&path)?;
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        Ok(Self { path, mtime, store })
    }

    /// Picks up keys created or revoked by the CLI while the agent runs.
    fn refresh(&mut self) {
        let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if mtime != self.mtime
            && let Ok(store) = KeyStore::open(&self.path)
        {
            self.store = store;
            self.mtime = mtime;
        }
    }

    fn check(&mut self, secret: &str, needed: Scope) -> Result<(), StatusCode> {
        self.refresh();
        match self.store.verify(secret) {
            Some(rec) if rec.scope.allows(needed) => Ok(()),
            Some(_) => Err(StatusCode::FORBIDDEN),
            None => Err(StatusCode::UNAUTHORIZED),
        }
    }
}

pub fn app_state(manager: Arc<Manager>, keys_path: PathBuf) -> Result<AppState, cogitator_core::keys::KeyError> {
    Ok(AppState { manager, keys: Arc::new(Mutex::new(KeyCache::open(keys_path)?)) })
}

pub fn router(state: AppState) -> Router {
    let infer = Router::new()
        .route("/v1/models", get(list_models))
        .route("/v1/cogitator/load", get(load_probe))
        .route("/v1/{*rest}", any(proxy))
        .route_layer(middleware::from_fn_with_state(state.clone(), |s, r, n| auth(s, r, n, Scope::Infer)));
    let manage = Router::new()
        .route("/api/v1/ledger", get(ledger))
        .route("/api/v1/yield", post(yield_now))
        .route_layer(middleware::from_fn_with_state(state.clone(), |s, r, n| auth(s, r, n, Scope::Manage)));
    Router::new().route("/health", get(health)).merge(infer).merge(manage).with_state(state)
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = json!({"error": {"message": message, "type": "cogitator_error", "code": code}});
    let mut resp = (status, Json(body)).into_response();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    }
    resp
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

async fn auth(State(state): State<AppState>, req: Request, next: Next, needed: Scope) -> Response {
    let Some(secret) = bearer(req.headers()) else {
        return error(StatusCode::UNAUTHORIZED, "missing_key", "missing bearer key");
    };
    let verdict = state.keys.lock().unwrap().check(secret, needed);
    match verdict {
        Ok(()) => next.run(req).await,
        Err(StatusCode::FORBIDDEN) => error(StatusCode::FORBIDDEN, "insufficient_scope", "key lacks the required scope"),
        Err(_) => error(StatusCode::UNAUTHORIZED, "invalid_key", "invalid key"),
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"status": "ok"}))
}

async fn list_models(State(state): State<AppState>) -> Json<serde_json::Value> {
    let view = state.manager.view();
    let data: Vec<_> = view
        .models
        .iter()
        .map(|m| json!({"id": m.id, "object": "model", "owned_by": "cogitator", "state": m.state, "memory_mb": m.memory_mb}))
        .collect();
    Json(json!({"object": "list", "data": data}))
}

async fn ledger(State(state): State<AppState>) -> Json<crate::manager::LedgerView> {
    Json(state.manager.view())
}

async fn yield_now(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({"unloaded": state.manager.yield_all().await}))
}

/// The busy probe Augur's pool uses: 200 when idle, 503 when the model has requests in flight.
async fn load_probe(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(model) = q.get("model") else {
        return error(StatusCode::BAD_REQUEST, "missing_model", "model query parameter required");
    };
    if !state.manager.has_model(model) {
        return error(StatusCode::NOT_FOUND, "model_not_found", "no such model");
    }
    if state.manager.is_busy(model) {
        return error(StatusCode::SERVICE_UNAVAILABLE, "busy", "model is busy");
    }
    Json(json!({"state": "idle"})).into_response()
}

/// Routes an OpenAI-style request to the engine that serves its `model`, streaming the answer back.
async fn proxy(State(state): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "request body too large"),
    };
    let model = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("model").and_then(|m| m.as_str().map(String::from)));
    let Some(model) = model else {
        return error(StatusCode::BAD_REQUEST, "missing_model", "request needs a model field");
    };

    let lease = match state.manager.ensure_loaded(&model).await {
        Ok(l) => l,
        Err(LoadError::NotFound) => return error(StatusCode::NOT_FOUND, "model_not_found", "no such model"),
        Err(LoadError::NoCapacity) => return error(StatusCode::SERVICE_UNAVAILABLE, "no_capacity", "not enough memory right now"),
        Err(LoadError::StartFailed(why)) => {
            tracing::error!(%model, %why, "engine start failed");
            return error(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable", "engine failed to start");
        }
    };

    let path = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let url = format!("http://127.0.0.1:{}{}", lease.port, path);
    let mut upstream = state.manager.http().request(parts.method.clone(), url).body(bytes);
    if let Some(ct) = parts.headers.get(header::CONTENT_TYPE) {
        upstream = upstream.header(header::CONTENT_TYPE, ct);
    }
    let resp = match upstream.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(%model, error = %e, "engine request failed");
            return error(StatusCode::BAD_GATEWAY, "engine_error", "engine did not answer");
        }
    };

    let mut out = Response::builder().status(resp.status());
    if let Some(ct) = resp.headers().get(header::CONTENT_TYPE) {
        out = out.header(header::CONTENT_TYPE, ct);
    }
    // The lease rides inside the stream, so the model stays pinned until the client has read the last byte.
    let stream = resp.bytes_stream().map(move |chunk| {
        let _held = &lease;
        chunk
    });
    out.body(Body::from_stream(stream)).unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "engine_error", "bad engine response"))
}
