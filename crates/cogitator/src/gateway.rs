//! The one public listener. Engines stay on localhost behind it.

use crate::activity::{self, Activity};
use crate::discovery;
use crate::fleet::{self, Fleet};
use crate::installer;
use crate::installs::{InstallQueue, RequestError};
use crate::resolver::{self, HostBudget, PinRequest, ResolveError};
use crate::manager::{Lease, LeaseError, LeaseRequest, LoadError, Manager, Probe, Renewal};
use crate::media::{MediaQueue, SubmitError};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use cogitator_core::config::{MEDIA_ENGINE_ID, split_member};
use cogitator_core::keys::{Class, GrantKind, KeyStore, Scope};
use futures_util::StreamExt;
use serde_json::json;
use sha2::Digest;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

/// JSON requests (chat, embeddings, with images inline) stay modest; an audio upload is a whole recording.
const MAX_BODY: usize = 64 * 1024 * 1024;
const MAX_UPLOAD: usize = 1024 * 1024 * 1024;
const MAX_MEDIA_BODY: usize = 65 * 1024 * 1024;

#[path = "embedding_spread.rs"]
mod embedding_spread;
mod share;
mod share_api;

#[derive(Clone)]
pub struct AppState {
    pub manager: Arc<Manager>,
    keys: Arc<Mutex<KeyCache>>,
    listen: String,
    installs: InstallQueue,
    fleet: Arc<Fleet>,
    hf: String,
    activity: Arc<Activity>,
    browse: Arc<crate::browse::Browser>,
    media: Option<MediaQueue>,
    pub(crate) sources: Option<Arc<crate::sources::SourceClient>>,
    pub profiles: Arc<crate::profiles::ProfileService>,
    samples: crate::samples::SampleService,
    access: Option<Arc<crate::access::Access>>,
    embeddings: Arc<embedding_spread::Spread>,
    sharing: Arc<share_api::Settings>,
    share_request_notifications: bool,
}

impl AppState {
    /// The address clients are told to use in the discovery document.
    pub fn with_listen(mut self, listen: &str) -> Self {
        self.listen = listen.to_string();
        self
    }

    /// Sets the machines this one may hand work to, and the name it reports itself by.
    pub fn with_fleet(mut self, fleet: Arc<Fleet>) -> Self {
        self.fleet = fleet;
        self
    }

    /// Points the page resolver at a Hugging Face mirror (tests use a local one).
    pub fn with_hf_endpoint(mut self, endpoint: &str) -> Self {
        self.hf = endpoint.trim_end_matches('/').to_string();
        self
    }

    /// Replaces the install queue, for a host that downloads from somewhere other than Hugging Face.
    pub fn with_installs(mut self, installs: InstallQueue) -> Self {
        self.installs = installs;
        self
    }

    /// Lets people the Cloudflare Access gate has already identified in without a key.
    pub fn with_access(mut self, access: Arc<crate::access::Access>) -> Self {
        self.access = Some(access);
        self
    }

    pub fn with_sharing(mut self, config: cogitator_core::config::ShareConfig, tokens: Option<Arc<dyn crate::cloudflare::ServiceTokens>>) -> Self {
        self.sharing = Arc::new(share_api::Settings::new(config, tokens));
        self
    }

    #[doc(hidden)]
    pub fn without_share_request_notifications(mut self) -> Self {
        self.share_request_notifications = false;
        self
    }

    pub fn flush_share_usage(&self, force: bool) -> Result<(), cogitator_core::keys::KeyError> {
        self.keys.lock().unwrap().store.flush_seen(force)
    }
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
        if mtime != self.mtime && self.store.reload().is_ok() {
            self.mtime = mtime;
        }
    }

    fn identity(&mut self, secret: &str, manager: &Manager) -> Option<BearerKey> {
        self.refresh();
        let rec = self.store.verify(secret)?;
        let share = if rec.scope == Scope::Share {
            let person_id = rec.person.as_ref()?;
            let person = self.store.person(person_id)?;
            Some(share::Grant {
                owner: format!("share:{}", rec.id),
                person_id: person_id.clone(),
                person: person.name.clone(),
                device_id: rec.id.clone(),
                device: rec.name.clone(),
                grants: person.grants(|id| manager.is_role(id)),
            })
        } else {
            None
        };
        Some(BearerKey {
            scope: rec.scope,
            class: rec.class,
            name: share.as_ref().map_or_else(|| rec.name.clone(), |share| share.owner.clone()),
            share,
        })
    }
}

#[derive(Clone)]
struct BearerKey {
    scope: Scope,
    class: Class,
    name: String,
    share: Option<share::Grant>,
}

pub fn app_state(manager: Arc<Manager>, keys_path: PathBuf) -> Result<AppState, cogitator_core::keys::KeyError> {
    if let Ok(log) = manager.jobs() {
        log.attach(&manager);
    }
    let registrar = manager.clone();
    let budgeter = manager.clone();
    let media = MediaQueue::open(manager.clone());
    let sources = crate::sources::SourceClient::for_manager(&manager).ok().map(Arc::new);
    let profiles = crate::profiles::ProfileService::open(manager.clone());
    let samples = crate::samples::SampleService::open(&manager, media.clone());
    let installs = InstallQueue::open(manager.data_dir().to_path_buf(), installer::hf_endpoint())
        .with_registrar(Arc::new(move || registrar.register_installed()))
        .with_budget(Arc::new(move || budgeter.view().budget_mb));
    Ok(AppState { manager, keys: Arc::new(Mutex::new(KeyCache::open(keys_path)?)), listen: "127.0.0.1:8470".into(), installs, fleet: Arc::new(Fleet::solo("cogitator")), hf: installer::hf_endpoint().trim_end_matches('/').to_string(), activity: Arc::default(), browse: Arc::default(), media, sources, profiles, samples, access: None, embeddings: Arc::default(), sharing: Arc::default(), share_request_notifications: true })
}

pub fn router(state: AppState) -> Router {
    let infer = Router::new()
        .merge(share_api::routes())
        .merge(crate::samples::infer_routes(state.samples.clone()))
        .route("/v1/models", get(list_models))
        .route("/v1/cogitator/load", get(load_probe))
        .route("/v1/cogitator/discovery", get(discovery_doc))
        .route("/v1/cogitator/ensure", post(ensure))
        .route("/v1/cogitator/catalog", get(catalog))
        .route("/v1/cogitator/capabilities", get(capabilities))
        .route("/v1/cogitator/governor", get(governor))
        .route("/v1/cogitator/installs", get(list_installs).post(request_install))
        .route("/v1/cogitator/app/{id}/{*path}", any(app_proxy))
        .route("/api/v1/media/jobs", get(media_list).post(media_submit).layer(DefaultBodyLimit::max(MAX_MEDIA_BODY)))
        .route("/api/v1/media/jobs/{id}", get(media_job))
        .route("/api/v1/media/jobs/{id}/cancel", post(media_cancel))
        .route("/api/v1/media/jobs/{id}/files/{index}", get(media_file))
        .route("/api/v1/media/models", get(media_models))
        .route("/api/v1/media/bundles", get(media_bundles))
        .route("/api/v1/media/variants", get(crate::sources::variants_route))
        .route("/api/v1/media/model-card", get(crate::sources::model_card_route))
        .route("/api/v1/media/tasks", get(crate::trending::tasks_route))
        .route("/api/v1/media/trending", get(crate::trending::trending_route))
        .route("/api/v1/media/search", get(crate::trending::search_route))
        .route("/api/v1/media/sizes", get(crate::trending::sizes_route))
        .route("/api/v1/media/similar", post(media_similar))
        .route("/v1/cogitator/read", post(read_document))
        .route("/api/v1/media/picks", get(crate::trending::picks_route))
        .route("/api/v1/media/profile", get(crate::profile_feed::get_profile))
        .route("/api/v1/media/profile/refresh", post(crate::profiles::refresh_profile))
        .route("/api/v1/media/models/preview", get(media_model_preview))
        .route("/v1/{*rest}", any(proxy))
        .route_layer(middleware::from_fn_with_state(state.clone(), |s, r, n| auth(s, r, n, Scope::Infer)));
    let manage = Router::new()
        .merge(share_api::manage_routes())
        .merge(crate::samples::manage_routes(state.samples.clone()))
        .route("/api/v1/ledger", get(ledger))
        .route("/api/v1/jobs", get(job_events))
        .route("/api/v1/jobs/{id}", get(job_snapshot))
        .route("/api/v1/hosts", get(hosts))
        .route("/api/v1/catalog", get(engine_catalog))
        .route("/api/v1/retention", get(retention_report))
        .route("/api/v1/stream", get(stream))
        .route("/api/v1/gate", get(gate_view))
        .route("/v1/cogitator/gate", get(gate_view))
        .route("/api/v1/vram", get(vram_view))
        .route("/api/v1/activity", get(activity_view))
        .route("/api/v1/gate/pause", post(gate_pause))
        .route("/api/v1/gate/resume", post(gate_resume))
        .route("/api/v1/yield", post(yield_now))
        .route("/api/v1/unload", post(unload))
        .route("/api/v1/lease", get(lease_status).post(lease_request))
        .route("/api/v1/lease/{id}/renew", post(lease_renew))
        .route("/api/v1/lease/{id}/release", post(lease_release))
        .route("/api/v1/resolve", post(resolve_page))
        .route("/api/v1/pin", post(pin_page))
        .route("/api/v1/browse/search", get(browse_search))
        .route("/api/v1/browse/model", get(browse_model))
        .route("/api/v1/installs/{id}/approve", post(approve_install))
        .route("/api/v1/installs/{id}/deny", post(deny_install))
        .route_layer(middleware::from_fn_with_state(state.clone(), |s, r, n| auth(s, r, n, Scope::Manage)));
    let ui = Router::new()
        .route("/", get(crate::ui::asset))
        .route("/ui", get(|| async { axum::response::Redirect::to("/") }))
        .route("/ui/", get(|| async { axum::response::Redirect::to("/") }))
        .route("/ui/{*path}", get(crate::ui::asset))
        .route("/favicon.ico", get(|h| crate::ui::asset(Some(axum::extract::Path("favicon.ico".into())), axum::extract::Query(Default::default()), h)))
        .layer(tower_http::compression::CompressionLayer::new());
    Router::new().route("/health", get(health)).route("/api/v1/whoami", get(whoami)).route(share::REDEEM, post(share_api::redeem)).merge(ui).merge(infer).merge(manage)
        .layer(middleware::from_fn_with_state(state.clone(), bearer_scope))
        .with_state(state)
}

static MEDIA_EMBED_CACHE: std::sync::OnceLock<Mutex<HashMap<[u8; 32], Vec<f64>>>> = std::sync::OnceLock::new();

#[derive(serde::Deserialize)]
struct SimilarRequest {
    query: String,
    items: Vec<SimilarItem>,
}

#[derive(serde::Deserialize)]
struct SimilarItem {
    id: String,
    text: String,
}

fn embedding_vectors(value: &serde_json::Value) -> Option<Vec<Vec<f64>>> {
    value["data"].as_array().and_then(|data| data.iter().map(|entry| entry["embedding"].as_array().map(|vector| vector.iter().filter_map(serde_json::Value::as_f64).collect::<Vec<_>>())).collect::<Option<Vec<_>>>())
}

/// The role that serves similarity scoring. EmbeddingGemma 2 wants a different prefix on a query than on a document.
const SIMILAR_ROLE: &str = "embed-gemma2";
const QUERY_PREFIX: &str = "task: search result | query: ";
const DOCUMENT_PREFIX: &str = "title: none | text: ";

async fn embed_texts(state: &AppState, class: Class, caller: &str, prefix: &str, texts: &[String]) -> Option<Vec<Vec<f64>>> {
    let input: Vec<String> = texts.iter().map(|text| format!("{prefix}{text}")).collect();
    let body = serde_json::to_vec(&json!({"model": SIMILAR_ROLE, "input": input})).ok()?;
    let request = Request::builder().method("POST").uri("/v1/embeddings").header(header::CONTENT_TYPE, "application/json").body(Body::from(body)).ok()?;
    let mut note = Note::default();
    let response = internal_proxy(state, class, caller, request, &mut note).await;
    if !response.status().is_success() { return None }
    let bytes = axum::body::to_bytes(response.into_body(), MAX_BODY).await.ok()?;
    embedding_vectors(&serde_json::from_slice(&bytes).ok()?)
}

async fn media_similar(State(state): State<AppState>, Extension(Caller(caller)): Extension<Caller>, Extension(class): Extension<Class>, body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>) -> Response {
    let Ok(Json(value)) = body else { return error(StatusCode::BAD_REQUEST, "source_error", "Send a JSON query and item list.") };
    let input = match serde_json::from_value::<SimilarRequest>(value) {
        Ok(input) if (1..=200).contains(&input.query.chars().count()) && (1..=200).contains(&input.items.len()) && input.items.iter().all(|item| !item.id.is_empty() && item.text.chars().count() <= 800) => input,
        _ => return error(StatusCode::BAD_REQUEST, "source_error", "Send a query of 1 to 200 characters and 1 to 200 items with ids and text up to 800 characters."),
    };
    if !state.manager.has_model(SIMILAR_ROLE) {
        return Json(json!({"available": false, "scores": {}})).into_response();
    }
    let Some(query) = embed_texts(&state, class, &caller, QUERY_PREFIX, std::slice::from_ref(&input.query)).await.and_then(|rows| rows.into_iter().next()) else {
        return Json(json!({"available": false, "scores": {}})).into_response();
    };
    let cache = MEDIA_EMBED_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut vectors = HashMap::new();
    let mut missing = Vec::new();
    let mut keys = Vec::new();
    {
        let cached = cache.lock().unwrap();
        for item in &input.items {
            let key: [u8; 32] = sha2::Sha256::digest(format!("{SIMILAR_ROLE}
{DOCUMENT_PREFIX}{}", item.text).as_bytes()).into();
            keys.push(key);
            if let Some(vector) = cached.get(&key) { vectors.insert(key, vector.clone()); }
            else { missing.push((key, item.text.clone())); }
        }
    }
    if !missing.is_empty() {
        let texts: Vec<_> = missing.iter().map(|(_, text)| text.clone()).collect();
        let Some(embedded) = embed_texts(&state, class, &caller, DOCUMENT_PREFIX, &texts).await.filter(|rows| rows.len() == missing.len()) else {
            return Json(json!({"available": false, "scores": {}})).into_response();
        };
        let mut cached = cache.lock().unwrap();
        for ((key, _), vector) in missing.into_iter().zip(embedded) {
            if cached.len() >= 2000 && let Some(oldest) = cached.keys().next().copied() { cached.remove(&oldest); }
            cached.insert(key, vector.clone());
            vectors.insert(key, vector);
        }
    }
    let magnitude = |v: &[f64]| v.iter().map(|n| n * n).sum::<f64>().sqrt();
    let qmag = magnitude(&query);
    let mut scores = serde_json::Map::new();
    for (item, key) in input.items.iter().zip(keys) {
        let vector = &vectors[&key];
        if vector.len() != query.len() || qmag == 0.0 || magnitude(vector) == 0.0 { continue }
        let cosine = query.iter().zip(vector).map(|(a, b)| a * b).sum::<f64>() / (qmag * magnitude(vector));
        scores.insert(item.id.clone(), json!(cosine.clamp(0.0, 1.0)));
    }
    Json(json!({"available": true, "scores": scores})).into_response()
}

/// The roles a read uses. The small vision model reads first, the careful reader (the `ocr` role) covers its failures, an optional
/// third reader votes in thorough mode, and figures are described by the `describe` role.
const READ_FAST: &str = "read-fast";
const READ_CAREFUL: &str = "ocr";
const READ_EXTRA: &str = "read-extra";
const READ_FIGURE: &str = "describe";
const MAX_REGIONS: usize = 40;

const READ_PROMPT: &str = "Read this image and write out everything on it as Markdown. Keep tables as Markdown tables with every row and column, and keep any page number.";
const READ_TABLE_PROMPT: &str = "Read this table and write it out as a Markdown table with every row and column and the header row. Copy every number exactly.";
const FIGURE_PROMPT: &str = "Describe this figure for someone who cannot see it: what kind of figure it is, what it shows, the labels and any numbers it carries, and what a reader should take from it. Be factual and concise.";

/// One model reply for an image, through the same chain, gate and fleet logic as any chat request.
async fn read_with(state: &AppState, class: Class, caller: &str, role: &str, prompt: &str, image: &str) -> Result<String, String> {
    let content = json!([{ "type": "text", "text": prompt }, { "type": "image_url", "image_url": { "url": image } }]);
    let body = serde_json::to_vec(&json!({ "model": role, "temperature": 0, "messages": [{ "role": "user", "content": content }] })).map_err(|e| e.to_string())?;
    let request = Request::builder().method("POST").uri("/v1/chat/completions").header(header::CONTENT_TYPE, "application/json").body(Body::from(body)).map_err(|e| e.to_string())?;
    let mut note = Note::default();
    let response = internal_proxy(state, class, caller, request, &mut note).await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_BODY).await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let said = serde_json::from_slice::<serde_json::Value>(&bytes).ok().and_then(|v| v["error"]["code"].as_str().map(String::from)).unwrap_or_else(|| status.as_u16().to_string());
        return Err(said);
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    value["choices"][0]["message"]["content"].as_str().map(|t| t.trim().to_string()).ok_or_else(|| "the answer had no content".to_string())
}

/// A reader's reply in the shape the merge compares (HTML tables become Markdown tables).
async fn read_tidy(state: &AppState, class: Class, caller: &str, role: &str, prompt: &str, image: &str) -> Result<String, String> {
    read_with(state, class, caller, role, prompt, image).await.map(|t| crate::read::tidy(&t))
}

async fn read_document(State(state): State<AppState>, Extension(Caller(caller)): Extension<Caller>, Extension(class): Extension<Class>, body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>) -> Response {
    use crate::read::{self, Effort, Kind, Reading};
    let began = Instant::now();
    let Ok(Json(value)) = body else { return error(StatusCode::BAD_REQUEST, "bad_request", "Send a JSON body with an effort and a list of regions.") };
    let Some(effort) = Effort::parse(value["effort"].as_str().unwrap_or("")) else {
        return error(StatusCode::BAD_REQUEST, "bad_request", "effort must be fast, balanced, or thorough.");
    };
    let Some(regions) = value["regions"].as_array().filter(|r| (1..=MAX_REGIONS).contains(&r.len())) else {
        return error(StatusCode::BAD_REQUEST, "bad_request", &format!("Send 1 to {MAX_REGIONS} regions."));
    };
    let has = |role: &str| state.manager.has_model(role);
    if !has(READ_FAST) && !has(READ_CAREFUL) {
        return error(StatusCode::NOT_FOUND, "model_not_found", "this host has no reader role (read-fast or ocr).");
    }
    let mut out = Vec::with_capacity(regions.len());
    let mut unanswered = 0;
    for region in regions {
        let id = region["id"].as_str().unwrap_or("").to_string();
        let image = region["image"].as_str().unwrap_or("");
        let Some(kind) = Kind::parse(region["kind"].as_str().unwrap_or("")) else {
            return error(StatusCode::BAD_REQUEST, "bad_request", &format!("region {id}: kind must be page, text, table, or figure."));
        };
        if id.is_empty() || !image.starts_with("data:image/") {
            return error(StatusCode::BAD_REQUEST, "bad_request", "each region needs an id and an image as a data:image/... URL.");
        }
        let prompt = if kind == Kind::Table { READ_TABLE_PROMPT } else { READ_PROMPT };
        let mut notes: Vec<String> = Vec::new();
        let mut readings: Vec<Reading> = Vec::new();
        let mut fast_bad = true;
        if has(READ_FAST) {
            match read_tidy(&state, class, &caller, READ_FAST, prompt, image).await {
                Ok(text) => {
                    fast_bad = !read::plausible(kind, &text);
                    if fast_bad {
                        notes.push(format!("{READ_FAST} gave a reply that failed the check"));
                    }
                    readings.push(Reading { reader: READ_FAST.to_string(), text });
                }
                Err(e) => notes.push(format!("{READ_FAST} did not answer ({e})")),
            }
        }
        let careful = match effort {
            Effort::Fast => false,
            Effort::Balanced => fast_bad,
            Effort::Thorough => true,
        };
        if careful && has(READ_CAREFUL) {
            match read_tidy(&state, class, &caller, READ_CAREFUL, prompt, image).await {
                Ok(text) => readings.insert(0, Reading { reader: READ_CAREFUL.to_string(), text }),
                Err(e) => notes.push(format!("{READ_CAREFUL} did not answer ({e})")),
            }
        }
        if effort == Effort::Thorough && has(READ_EXTRA) {
            match read_tidy(&state, class, &caller, READ_EXTRA, prompt, image).await {
                Ok(text) => readings.push(Reading { reader: READ_EXTRA.to_string(), text }),
                Err(e) => notes.push(format!("{READ_EXTRA} did not answer ({e})")),
            }
        }
        let merged = read::merge(&readings);
        if merged.readers.is_empty() {
            unanswered += 1;
        }
        let mut description = None;
        if kind == Kind::Figure && has(READ_FIGURE) {
            let context = region["context"].as_str().unwrap_or("").trim();
            let figure_prompt = if context.is_empty() { FIGURE_PROMPT.to_string() } else { format!("{FIGURE_PROMPT}\n\nThe page says this about the figure:\n{context}") };
            match read_with(&state, class, &caller, READ_FIGURE, &figure_prompt, image).await {
                Ok(text) => description = Some(text),
                Err(e) => notes.push(format!("{READ_FIGURE} did not answer ({e})")),
            }
        }
        out.push(read::region_json(&id, kind, &merged, description.as_deref(), &notes));
    }
    let note = Note { asked: "read".into(), activity: "read".into(), ..Note::default() };
    let resp = if unanswered == regions.len() {
        error(StatusCode::SERVICE_UNAVAILABLE, "gate_closed", "no reader could answer right now; try again shortly.")
    } else {
        Json(json!({ "effort": effort, "regions": out })).into_response()
    };
    state.log(&caller, class, "read", note, &resp, began);
    resp
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = json!({"error": {"message": message, "type": "cogitator_error", "code": code}});
    let mut resp = (status, Json(body)).into_response();
    if let Ok(v) = HeaderValue::from_str(code) {
        resp.headers_mut().insert("x-cogitator-error", v);
    }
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

fn insufficient_scope() -> Response {
    error(StatusCode::FORBIDDEN, "insufficient_scope", "key lacks the required scope")
}

// Share scope also covers public assets and paths that match no handler.
async fn bearer_scope(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let identity = bearer(req.headers()).and_then(|secret| state.keys.lock().unwrap().identity(secret, &state.manager));
    if let Some(key) = identity {
        if key.share.is_some() {
            let Some(route) = share::Route::of(&req) else { return insufficient_scope() };
            req.extensions_mut().insert(route);
            req.headers_mut().remove(fleet::VIA_HEADER);
            req.headers_mut().remove("x-cogitator-job-parent");
        }
        req.extensions_mut().insert(key);
    }
    next.run(req).await
}

async fn auth(State(state): State<AppState>, mut req: Request, next: Next, needed: Scope) -> Response {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|p| p.0);
    let metadata = crate::jobs::Metadata::from_headers(req.headers(), peer);
    let parent_id = req.headers().get("x-cogitator-job-parent").and_then(|v| v.to_str().ok()).filter(|id| id.split_once(':').is_some_and(|(node, local)| crate::jobs::valid_id(node) && crate::jobs::valid_id(local))).map(String::from);
    let private = req.headers().contains_key(fleet::VIA_HEADER) && req.headers().get(fleet::PRIVATE_HEADER).is_some_and(|value| value == "1");
    let mut context = crate::jobs::Context { metadata: if private { Default::default() } else { metadata }, parent_id, suppress_summary: private };
    if bearer(req.headers()).is_none() {
        return match access_identity(&state, req.headers()).await {
            Some(Ok(email)) => {
                req.extensions_mut().insert(Class::Interactive);
                req.extensions_mut().insert(Caller(email));
                crate::jobs::CONTEXT.scope(context, job_request(&state, req, next)).await
            }
            Some(Err(refusal)) => access_refusal(refusal),
            None => error(StatusCode::UNAUTHORIZED, "missing_key", "missing bearer key"),
        };
    }
    let Some(key) = req.extensions_mut().remove::<BearerKey>() else {
        return error(StatusCode::UNAUTHORIZED, "invalid_key", "invalid key");
    };
    req.extensions_mut().insert(key.scope);
    let share_device = key.share.as_ref().map(|grant| grant.device_id.clone());
    let class = if let Some(grant) = key.share {
        let Some(route) = req.extensions_mut().remove::<share::Route>().filter(|_| needed == Scope::Infer) else {
            return insufficient_scope();
        };
        let class = if !matches!(route, share::Route::Read | share::Route::Control) {
            match share::prepare_proxy(&state, req, &grant, route).await {
                Ok((prepared, class)) => {
                    req = prepared;
                    class
                }
                Err(err) => return err.into_response(),
            }
        } else {
            Class::Low
        };
        context.metadata = Default::default();
        context.suppress_summary = true;
        req.extensions_mut().insert(grant);
        class
    } else {
        if !key.scope.allows(needed) {
            return insufficient_scope();
        }
        match req.headers().get(fleet::CLASS_HEADER).map(|v| v.as_bytes()) {
            Some(b"low") => Class::Low,
            Some(b"normal") if key.class == Class::Interactive => Class::Normal,
            _ => key.class,
        }
    };
    req.extensions_mut().insert(class);
    req.extensions_mut().insert(Caller(key.name));
    let used = (req.uri().path() != "/api/v1/media/jobs").then(|| req.extensions().get::<share::ValidatedModel>().cloned()).flatten();
    let mut response = crate::jobs::CONTEXT.scope(context, job_request(&state, req, next)).await;
    if let Some(device) = share_device {
        let served = used.filter(|_| response.status().is_success());
        record_share_usage(&state.keys, &device, served.as_ref().map(|model| &model.0));
        if response.status().is_server_error() && !matches!(response.headers().get("x-cogitator-error").and_then(|code| code.to_str().ok()), Some("token_delete_failed" | "share_unavailable")) {
            let code = response.headers().get("x-cogitator-error").and_then(|code| code.to_str().ok()).unwrap_or("engine_error");
            let retry = response.headers().get(header::RETRY_AFTER).cloned();
            response = error(response.status(), code, "the service could not serve the request");
            if let Some(retry) = retry {
                response.headers_mut().insert(header::RETRY_AFTER, retry);
            }
        }
    }
    response
}

/// The signed-in person, when the Access gate is configured and the request carries its token. `None` means the
/// request did not try to sign in that way (no Access config, or no token), so the caller falls back to the key rules.
async fn access_identity(state: &AppState, headers: &HeaderMap) -> Option<Result<String, crate::access::Refusal>> {
    let access = state.access.as_ref()?;
    let token = headers.get(crate::access::TOKEN_HEADER)?.to_str().ok()?;
    Some(access.verify(token).await)
}

fn access_refusal(refusal: crate::access::Refusal) -> Response {
    use crate::access::Refusal;
    match refusal {
        Refusal::Invalid => error(StatusCode::UNAUTHORIZED, "invalid_access_token", "the sign-in token could not be verified"),
        Refusal::NotAllowed(_) => error(StatusCode::FORBIDDEN, "not_allowed", "this account may not manage this machine"),
        Refusal::KeysUnavailable => error(StatusCode::SERVICE_UNAVAILABLE, "access_keys_unavailable", "Cloudflare's signing keys could not be fetched"),
    }
}

/// Tells the cabinet who is signed in so it can skip the key box. No auth: it only describes the caller.
async fn whoami(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let access = state.access.is_some();
    let body = match access_identity(&state, &headers).await {
        Some(Ok(email)) => json!({ "access": access, "signed_in": true, "email": email, "manage": true }),
        Some(Err(crate::access::Refusal::NotAllowed(email))) => json!({ "access": access, "signed_in": true, "email": email, "manage": false }),
        _ => json!({ "access": access, "signed_in": false, "manage": false }),
    };
    Json(body).into_response()
}

/// The name of the key that made the request.
#[derive(Clone)]
pub(crate) struct Caller(pub(crate) String);

fn load_error(e: LoadError, model: &str) -> Response {
    match e {
        LoadError::Preempted(secs) => preempted(secs),
        LoadError::NotFound => error(StatusCode::NOT_FOUND, "model_not_found", "no such model"),
        LoadError::Deferred => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "deferred",
            "low-priority work waits until a model can load without evicting another",
        ),
        LoadError::NoCapacity => error(StatusCode::SERVICE_UNAVAILABLE, "no_capacity", "not enough memory right now"),
        LoadError::GateClosed(why) => error(StatusCode::SERVICE_UNAVAILABLE, "gate_closed", &format!("the GPU is kept free right now: {why}")),
        LoadError::StartFailed(why) => {
            tracing::error!(%model, %why, "engine start failed");
            error(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable", "engine failed to start")
        }
    }
}

fn preempted(secs: u64) -> Response {
    let mut resp = error(StatusCode::SERVICE_UNAVAILABLE, "preempted", "interactive work needs this engine's memory; retry elsewhere");
    resp.headers_mut().insert("x-cogitator-retry", HeaderValue::from_static("elsewhere"));
    resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_str(&secs.max(1).to_string()).unwrap());
    resp
}

/// Loads a model (or a role's first workable model) now, so the next request starts warm.
async fn ensure(State(state): State<AppState>, Extension(class): Extension<Class>, Extension(Caller(caller)): Extension<Caller>, Json(body): Json<serde_json::Value>) -> Response {
    let began = Instant::now();
    let mut note = Note::default();
    let resp = ensure_run(&state, class, &body, &mut note).await;
    state.log(&caller, class, "ensure", note, &resp, began);
    resp
}

async fn ensure_run(state: &AppState, class: Class, body: &serde_json::Value, note: &mut Note) -> Response {
    let Some(model) = body.get("model").and_then(|m| m.as_str()) else {
        return error(StatusCode::BAD_REQUEST, "missing_model", "request needs a model field");
    };
    note.asked = model.to_string();
    let loaded = state.manager.loaded_ids();
    match state.manager.ensure_any(model, class).await {
        Ok((_lease, served_by)) => {
            note.woke = !loaded.contains(&served_by);
            note.served = Some((state.fleet.name().to_string(), served_by.clone()));
            Json(json!({"state": "ready", "serving": served_by})).into_response()
        }
        Err(e) => load_error(e, model),
    }
}

fn media_unavailable() -> Response {
    error(StatusCode::NOT_FOUND, "media_unavailable", "this host does not generate media")
}

fn no_such_job() -> Response {
    error(StatusCode::NOT_FOUND, "job_not_found", "no such job")
}

async fn media_submit(State(state): State<AppState>, Extension(class): Extension<Class>, Extension(Caller(caller)): Extension<Caller>, scope: Option<Extension<Scope>>, grant: Option<Extension<share::Grant>>, model: Option<Extension<share::ValidatedModel>>, Json(mut body): Json<serde_json::Value>) -> Response {
    if body["task"] == "video_to_video" && !scope.is_some_and(|Extension(scope)| scope.allows(Scope::Manage)) {
        return insufficient_scope();
    }
    let owner = grant.as_ref().map_or(caller.as_str(), |grant| grant.owner.as_str());
    if let Some(Extension(model)) = &model {
        let Some(model) = share::media_model(&state, &model.0) else {
            return error(StatusCode::BAD_REQUEST, "invalid_request", "the shared model does not accept media jobs");
        };
        body["model"] = json!(model);
    }
    let began = Instant::now();
    let note = Note { asked: format!("media {}", body["task"].as_str().unwrap_or("create")), ..Note::default() };
    let resp = match state.media.as_ref() {
        None => media_unavailable(),
        Some(queue) => match match (&grant, model) {
            (Some(Extension(grant)), Some(Extension(model))) => {
                let keys = state.keys.clone();
                let device = grant.device_id.clone();
                queue.submit_shared(owner, class, &body, Arc::new(move || record_share_usage(&keys, &device, Some(&model.0))))
            }
            _ => queue.submit(owner, class, &body),
        } {
            Ok(view) => {
                let location = format!("/api/v1/media/jobs/{}", view.id);
                let mut resp = (StatusCode::ACCEPTED, Json(view)).into_response();
                if let Ok(v) = HeaderValue::from_str(&location) {
                    resp.headers_mut().insert(header::LOCATION, v);
                }
                resp
            }
            Err(SubmitError::Invalid(why)) => error(StatusCode::BAD_REQUEST, "invalid_request", &why),
        },
    };
    state.log(&caller, class, "media", note, &resp, began);
    resp
}

async fn media_list(State(state): State<AppState>, Extension(Caller(caller)): Extension<Caller>, grant: Option<Extension<share::Grant>>) -> Response {
    let owner = grant.as_ref().map_or(caller.as_str(), |grant| grant.owner.as_str());
    match state.media.as_ref() {
        None => media_unavailable(),
        Some(queue) => Json(json!({"jobs": queue.list(owner)})).into_response(),
    }
}

async fn media_job(State(state): State<AppState>, Extension(Caller(caller)): Extension<Caller>, grant: Option<Extension<share::Grant>>, Path(id): Path<String>) -> Response {
    let owner = grant.as_ref().map_or(caller.as_str(), |grant| grant.owner.as_str());
    match state.media.as_ref() {
        None => media_unavailable(),
        Some(queue) => queue.view(owner, &id).map_or_else(no_such_job, |v| Json(v).into_response()),
    }
}

async fn media_cancel(State(state): State<AppState>, Extension(Caller(caller)): Extension<Caller>, grant: Option<Extension<share::Grant>>, Path(id): Path<String>) -> Response {
    let owner = grant.as_ref().map_or(caller.as_str(), |grant| grant.owner.as_str());
    match state.media.as_ref() {
        None => media_unavailable(),
        Some(queue) => queue.cancel(owner, &id).map_or_else(no_such_job, |v| Json(v).into_response()),
    }
}

async fn media_file(State(state): State<AppState>, Extension(Caller(caller)): Extension<Caller>, grant: Option<Extension<share::Grant>>, Path((id, index)): Path<(String, usize)>) -> Response {
    let owner = grant.as_ref().map_or(caller.as_str(), |grant| grant.owner.as_str());
    match state.media.as_ref() {
        None => media_unavailable(),
        Some(queue) => match queue.file(owner, &id, index) {
            Some((bytes, content_type)) => {
                let mut resp = bytes.into_response();
                if let Ok(v) = HeaderValue::from_str(&content_type) {
                    resp.headers_mut().insert(header::CONTENT_TYPE, v);
                }
                resp
            }
            None => error(StatusCode::NOT_FOUND, "file_not_found", "no such result file"),
        },
    }
}

async fn media_models(State(state): State<AppState>, grant: Option<Extension<share::Grant>>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(queue) = state.media.as_ref() else { return media_unavailable() };
    let kind = q.get("kind").map(String::as_str);
    let mut models: Vec<_> = if let Some(Extension(grant)) = &grant {
        if grant.allows(MEDIA_ENGINE_ID, GrantKind::Model) && state.manager.media_config().is_some() && kind.is_none_or(|k| k == "image") {
            vec![json!({"name": MEDIA_ENGINE_ID, "kind": "image", "engine": "comfyui", "edit": false})]
        } else {
            Vec::new()
        }
    } else {
        let models = tokio::task::spawn_blocking({
            let queue = queue.clone();
            move || queue.models()
        })
        .await
        .unwrap_or_default();
        models.into_iter().filter(|m| kind.is_none_or(|k| m.kind == k)).map(|m| json!(m)).collect()
    };
    if let Some(sd) = state.manager.sd_config() {
        for m in &sd.models {
            let model_kind = match m.kind { cogitator_core::config::SdKind::Image => "image", cogitator_core::config::SdKind::Video => "video" };
            if kind.is_none_or(|k| model_kind == k) && grant.as_ref().is_none_or(|g| g.allows(&m.name, GrantKind::Model)) {
                models.push(json!({"name": m.name, "kind": model_kind, "engine": "sd", "edit": m.edit}));
            }
        }
    }
    if let Some(Extension(grant)) = &grant {
        for role in grant.grants.iter().filter(|grant| grant.kind == GrantKind::Role) {
            if let Some(backend) = share::media_model(&state, role)
                && let Some(model) = share::media_description(&state, &backend, &role.id)
                && kind.is_none_or(|kind| model["kind"] == kind)
            {
                models.push(model);
            }
        }
    }
    Json(json!({"models": models})).into_response()
}

async fn media_bundles(State(state): State<AppState>) -> Response {
    let Some(queue) = state.media.as_ref() else { return media_unavailable() };
    let bundles = tokio::task::spawn_blocking({
        let queue = queue.clone();
        move || crate::families::Catalog::builtin().bundles(&queue.models())
    })
    .await
    .unwrap_or_default();
    Json(json!({"bundles": bundles})).into_response()
}

async fn media_model_preview(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(queue) = state.media.as_ref() else { return media_unavailable() };
    match q.get("id").and_then(|id| queue.model_preview(id)) {
        Some((bytes, content_type)) => {
            let mut resp = bytes.into_response();
            if let Ok(v) = HeaderValue::from_str(&content_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
            resp
        }
        None => error(StatusCode::NOT_FOUND, "no_preview", "no preview for that model"),
    }
}

/// What each served model takes in and gives back, and the settings a client may offer for it (see `capabilities`).
async fn capabilities(State(state): State<AppState>, grant: Option<Extension<share::Grant>>) -> Json<serde_json::Value> {
    let document = capabilities_document(&state);
    match grant {
        Some(Extension(grant)) => Json(shared_capabilities(&state, &grant, &document)),
        None => Json(document),
    }
}

fn shared_capabilities(state: &AppState, grant: &share::Grant, document: &serde_json::Value) -> serde_json::Value {
    let mut models = Vec::new();
    for model in document["models"].as_array().into_iter().flatten() {
        if model["id"].as_str().is_some_and(|id| grant.allows(id, GrantKind::Model)) {
            let mut public = model.clone();
            public.as_object_mut().unwrap().remove("memory_mb");
            if let Some(fingerprint) = public.get_mut("fingerprint").and_then(serde_json::Value::as_object_mut) {
                fingerprint.remove("source");
            }
            models.push(public);
        }
    }
    let roles: Vec<_> = document["roles"].as_array().into_iter().flatten()
        .filter(|role| role["id"].as_str().is_some_and(|id| grant.allows(id, GrantKind::Role)))
        .map(|role| json!({"id": role["id"]}))
        .collect();
    let mut media = Vec::new();
    for task in document["media"].as_array().into_iter().flatten() {
        if grant.allows(MEDIA_ENGINE_ID, GrantKind::Model) && state.manager.media_config().is_some() {
            let mut task = task.clone();
            task["model"] = json!(MEDIA_ENGINE_ID);
            media.push(task);
        } else if task["model"].as_str().is_some_and(|id| grant.allows(id, GrantKind::Model) && state.manager.sd_config().is_some_and(|sd| sd.model(id).is_some())) {
            media.push(task.clone());
        }
        for role in grant.grants.iter().filter(|grant| grant.kind == GrantKind::Role) {
            if share::media_model(state, role).is_some_and(|backend| task["model"] == backend) {
                let mut task = task.clone();
                task["model"] = json!(role.id);
                media.push(task);
            }
        }
    }
    json!({"schema": document["schema"], "models": models, "roles": roles, "media": media})
}

fn capabilities_document(state: &AppState) -> serde_json::Value {
    let view = state.manager.view();
    let served: Vec<_> = view
        .models
        .iter()
        .map(|m| {
            let cfg = state.manager.engine_config(&m.id);
            crate::capabilities::Served {
                id: m.id.clone(),
                state: m.state.to_string(),
                memory_mb: m.memory_mb,
                command: cfg.as_ref().map(|c| c.command.to_string_lossy().to_string()).unwrap_or_default(),
                args: cfg.map(|c| c.args).unwrap_or_default(),
            }
        })
        .collect();
    let catalog = cogitator_core::catalog::Catalog::for_data(state.manager.data_dir());
    let mut document = crate::capabilities::build(state.fleet.name(), &served, &state.manager.role_names(), &catalog);
    document["jobLedger"] = json!({"version": 1, "endpoint": "/api/v1/jobs", "snapshot": "/api/v1/jobs/{id}", "scope": "manage"});
    if let Some(models) = document["models"].as_array_mut() {
        for model in models {
            model["elastic"] = json!(model["id"].as_str().is_some_and(|id| state.manager.is_elastic(id)));
        }
    }
    document
}

/// For a tool that picks a model for a task: each engine here with what it is for, and each role with its chain.
async fn engine_catalog(State(state): State<AppState>) -> Json<serde_json::Value> {
    let view = state.manager.view();
    let engines: Vec<_> = view
        .models
        .iter()
        .filter_map(|m| {
            let cfg = state.manager.engine_config(&m.id)?;
            Some(crate::capabilities::CatalogEngine {
                id: m.id.clone(),
                state: m.state.to_string(),
                memory_mb: m.memory_mb,
                command: cfg.command.to_string_lossy().to_string(),
                args: cfg.args,
                uses: cfg.uses,
                backups: cfg.backups,
                strengths: cfg.strengths,
                limits: cfg.limits,
            })
        })
        .collect();
    let roles: Vec<_> = state.manager.role_names().into_iter().map(|(name, chain)| {
        let refuses = state.fleet.refuses_degrade(&name);
        (name, chain, refuses)
    }).collect();
    let catalog = cogitator_core::catalog::Catalog::for_data(state.manager.data_dir());
    Json(crate::capabilities::engine_catalog(state.fleet.name(), &engines, &roles, &catalog))
}

/// Downloaded models that have sat unused for `days` (default 30) or were never wired to an engine, each with its role
/// and what already covers it. It only reports: deleting anything is the owner's call.
async fn retention_report(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let days = match q.get("days") {
        None => 30,
        Some(d) => match d.parse::<u64>() {
            Ok(n) if (1..=3650).contains(&n) => n,
            _ => return error(StatusCode::BAD_REQUEST, "bad_days", "days must be a whole number from 1 to 3650"),
        },
    };
    let data_dir = state.manager.data_dir().to_path_buf();
    let lock = installer::ModelLock::load(&data_dir).unwrap_or_default();
    let catalog = cogitator_core::catalog::Catalog::for_data(&data_dir);
    let secs = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs());
    let files: Vec<crate::retention::FileFact> = lock
        .models
        .iter()
        .map(|m| crate::retention::FileFact {
            name: m.name.clone(),
            path: m.path.to_string_lossy().to_string(),
            size: m.size,
            modified: std::fs::metadata(&m.path).and_then(|f| f.modified()).ok().and_then(secs),
            catalog: m.catalog.clone(),
            catalog_kind: m.catalog.as_ref().and_then(|id| catalog.models.iter().find(|c| &c.id == id)).map(|c| c.kind.clone()),
        })
        .collect();
    let engines: Vec<crate::retention::EngineFact> = state
        .manager
        .model_ids()
        .into_iter()
        .filter_map(|id| {
            let cfg = state.manager.engine_config(&id)?;
            Some(crate::retention::EngineFact {
                command: cfg.command.to_string_lossy().to_string(),
                args: cfg.args.clone(),
                pinned: cfg.resident || cfg.warm || cfg.elastic,
                last_served: state.manager.usage().last_served(&id),
                id,
            })
        })
        .collect();
    let roles = state.manager.role_names();
    let report = crate::retention::report(&crate::retention::Input {
        now: crate::usage::now_secs(),
        days,
        tracking_since: state.manager.usage().since(),
        files: &files,
        engines: &engines,
        roles: &roles,
    });
    Json(serde_json::to_value(report).unwrap_or_else(|_| json!({}))).into_response()
}

/// The resource governor answer for a batch worker between units of accelerated work (`class` is embed, derive or
/// vector-index; `interactive=true` marks work a person is waiting on).
async fn governor(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(class) = q.get("class").and_then(|c| crate::governor::WorkClass::parse(c)) else {
        return error(StatusCode::BAD_REQUEST, "bad_class", "class must be embed, derive or vector-index");
    };
    let interactive = q.get("interactive").is_some_and(|v| v == "true" || v == "1");
    match state.manager.gate() {
        Some(gate) => Json(serde_json::to_value(crate::governor::judge(gate, class, interactive)).unwrap_or_else(|_| json!({}))).into_response(),
        None => Json(crate::governor::ungated(class)).into_response(),
    }
}

async fn catalog(State(state): State<AppState>) -> Json<serde_json::Value> {
    let c = cogitator_core::catalog::Catalog::for_data(state.manager.data_dir());
    let lock = installer::ModelLock::load(state.manager.data_dir()).ok();
    let models: Vec<_> = c
        .models
        .iter()
        .map(|m| {
            let installed = lock.as_ref().is_some_and(|l| l.models.iter().any(|i| i.catalog.as_deref() == Some(m.id.as_str())));
            json!({
                "id": m.id, "title": m.title, "kind": m.kind, "source": m.source, "license": m.license,
                "base": m.base, "provenance": m.provenance, "memory_mb": m.memory_mb,
                "size_mb": m.files.iter().map(|f| f.size).sum::<u64>() / 1_000_000,
                "revision": m.revision, "origin": m.origin, "installed": installed,
                "priority": state.manager.template_priority(&m.kind),
                "files": m.files.iter().map(|f| json!({"path": f.path, "sha256": f.sha256, "size": f.size, "role": f.role})).collect::<Vec<_>>(),
            })
        })
        .collect();
    Json(json!({"models": models}))
}

fn request_error(e: RequestError) -> Response {
    let (status, code) = match &e {
        RequestError::UnknownModel(_) => (StatusCode::NOT_FOUND, "unknown_model"),
        RequestError::AlreadyInstalled(_) => (StatusCode::CONFLICT, "already_installed"),
        RequestError::DoesNotFit { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "does_not_fit"),
        RequestError::NotFound(_) => (StatusCode::NOT_FOUND, "request_not_found"),
        RequestError::NotPending(_) => (StatusCode::CONFLICT, "not_pending"),
        RequestError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "install_error"),
    };
    error(status, code, &e.to_string())
}

async fn list_installs(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({"requests": state.installs.list()}))
}

async fn request_install(State(state): State<AppState>, Extension(Caller(name)): Extension<Caller>, Json(body): Json<serde_json::Value>) -> Response {
    let Some(id) = body.get("catalog_id").and_then(|m| m.as_str()) else {
        return error(StatusCode::BAD_REQUEST, "missing_catalog_id", "request needs a catalog_id field");
    };
    match state.installs.request(id, &name) {
        Ok(r) => (StatusCode::ACCEPTED, Json(json!(r))).into_response(),
        Err(e) => request_error(e),
    }
}

async fn approve_install(State(state): State<AppState>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    match state.installs.approve(&id) {
        Ok(r) => (StatusCode::ACCEPTED, Json(json!(r))).into_response(),
        Err(e) => request_error(e),
    }
}

async fn deny_install(State(state): State<AppState>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    match state.installs.deny(&id) {
        Ok(r) => Json(json!(r)).into_response(),
        Err(e) => request_error(e),
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"status": "ok"}))
}

async fn list_models(State(state): State<AppState>, headers: axum::http::HeaderMap, grant: Option<Extension<share::Grant>>) -> Response {
    if let Some(Extension(grant)) = grant {
        let view = state.manager.view();
        let mut data: Vec<_> = view.models.iter()
            .filter(|m| grant.allows(&m.id, GrantKind::Model))
            .map(|m| json!({"id": m.id, "object": "model", "owned_by": "cogitator", "state": m.state}))
            .collect();
        for (name, _) in state.manager.role_names().into_iter().filter(|(name, _)| grant.allows(name, GrantKind::Role)) {
            data.push(json!({"id": name, "object": "model", "owned_by": "cogitator", "role": true}));
        }
        for peer in state.fleet.peer_models() {
            if let Some(id) = peer["id"].as_str().filter(|id| grant.allows(id, GrantKind::Model)) {
                data.push(json!({"id": id, "object": "model", "owned_by": "cogitator"}));
            }
        }
        return Json(json!({"object": "list", "data": data})).into_response();
    }
    // A machine stepping aside for its owner (a game, or a hand pause) leaves the shared roster: a peer's poll gets a
    // refusal and drops this machine and its models until the answer comes back. The owner's own clients still see them.
    if headers.contains_key(fleet::VIA_HEADER)
        && let Some(why) = state.manager.gate().and_then(|g| g.media_hold())
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, "yielding", &format!("this machine has stepped out of the fleet: {why}"));
    }
    let view = state.manager.view();
    let mut data: Vec<_> = view
        .models
        .iter()
        .map(|m| json!({"id": m.id, "object": "model", "owned_by": "cogitator",
            "state": if headers.contains_key(fleet::VIA_HEADER) && state.manager.is_loading(&m.id) { "loading" } else { m.state },
            "memory_mb": m.memory_mb}))
        .collect();
    for (name, chain) in state.manager.role_names() {
        data.push(json!({"id": name, "object": "model", "owned_by": "cogitator", "role": true, "chain": chain}));
    }
    // A peer polling this list wants only what this machine serves itself. Handing back the models this machine
    // heard about from other peers would nest their names (`a@b@c@b`) and, between two machines that peer each
    // other, grow the list on every poll.
    if !headers.contains_key(fleet::VIA_HEADER) {
        data.extend(state.fleet.peer_models());
    }
    Json(json!({"object": "list", "data": data})).into_response()
}

async fn discovery_doc(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(discovery::build(&state.manager, &state.listen))
}

async fn ledger(State(state): State<AppState>) -> Json<crate::manager::LedgerView> {
    Json(state.manager.view())
}

/// Video memory as the GPU reports it beside what the ledger believes: the device, each engine's real share, other
/// programs, and where the two disagree.
fn vram_doc(state: &AppState) -> serde_json::Value {
    let ledger = state.manager.view();
    let view = crate::vram::analyse(&crate::vram::read(), &state.manager.engine_procs(), ledger.used_mb, ledger.budget_mb.saturating_sub(ledger.leased_mb), std::process::id());
    serde_json::to_value(view).unwrap_or_else(|_| json!({}))
}

async fn job_events(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> Response {
    let Some(since) = crate::jobs::cursor(query.get("since").map_or("0", String::as_str)) else {
        return error(StatusCode::BAD_REQUEST, "invalid_cursor", "The job cursor must be an unsigned decimal integer.");
    };
    let Ok(log) = state.manager.jobs() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "job_log_unavailable", "The job log is unavailable.");
    };
    match log.page(since) {
        Ok(page) => Json(page).into_response(),
        Err(crate::jobs::PageError::Stale { oldest }) => (StatusCode::GONE, Json(json!({"error": {"code": "cursor_expired", "message": "The job cursor is older than the retained log.", "oldest": oldest, "retentionDays": 7}}))).into_response(),
        Err(crate::jobs::PageError::Future) => error(StatusCode::BAD_REQUEST, "future_cursor", "The job cursor is newer than this node's log."),
        Err(crate::jobs::PageError::Unavailable) => error(StatusCode::SERVICE_UNAVAILABLE, "job_log_unavailable", "The job log is unavailable."),
    }
}

async fn job_snapshot(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.manager.jobs() {
        Ok(log) => match log.get(&id) {
            Some(job) => Json(job).into_response(),
            None => no_such_job(),
        },
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "job_log_unavailable", "The job log is unavailable."),
    }
}

async fn job_request(state: &AppState, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let inference = req.method() == axum::http::Method::POST
        && ((path.starts_with("/v1/") && !matches!(path, "/v1/cogitator/installs" | "/v1/cogitator/ensure" | share::REQUESTS)) || path == "/api/v1/media/similar");
    if !inference {
        return next.run(req).await;
    }
    let Some(job) = state.manager.start_job(crate::jobs::Kind::LlmRequest, Some(path), None, &activity_of(path.trim_start_matches("/v1/"))) else {
        return next.run(req).await;
    };
    let context = job.context();
    let response = crate::jobs::CONTEXT.scope(context, next.run(req)).await;
    track_job_response(job, response)
}

async fn internal_proxy(state: &AppState, class: Class, caller: &str, request: Request, note: &mut Note) -> Response {
    let path = request.uri().path();
    let Some(job) = state.manager.start_job(crate::jobs::Kind::LlmRequest, Some(path), None, &activity_of(path.trim_start_matches("/v1/"))) else {
        return proxy_run(state, class, caller, request, note).await;
    };
    let response = crate::jobs::CONTEXT.scope(job.context(), proxy_run(state, class, caller, request, note)).await;
    track_job_response(job, response)
}

fn track_job_response(job: crate::jobs::Guard, response: Response) -> Response {
    let failed = !response.status().is_success();
    let stream_failure = response.extensions().get::<StreamFailure>().cloned();
    if let Some(model) = response.headers().get("x-cogitator-model").and_then(|v| v.to_str().ok()) {
        let _ = job.log.patch(&job.local_id, |j| j.model = Some(crate::jobs::metadata_line(model)));
    }
    let (parts, body) = response.into_parts();
    let stream = futures_util::stream::unfold((body.into_data_stream(), Some(job), crate::jobs::UsageReader::default(), stream_failure), move |(mut stream, mut job, mut usage, stream_failure)| async move {
        match stream.next().await {
            Some(chunk) => {
                if let Some(job) = &mut job {
                    match &chunk {
                        Ok(bytes) => usage.push(bytes, &job.log, &job.local_id),
                        Err(_) => {
                            let _ = job.finish(crate::jobs::State::Failed, "stream_failed");
                        }
                    }
                }
                Some((chunk, (stream, job, usage, stream_failure)))
            }
            None => {
                if let Some(job) = &mut job {
                    usage.finish(&job.log, &job.local_id);
                    let stream_failed = stream_failure.as_ref().is_some_and(|failure| failure.0.load(std::sync::atomic::Ordering::Relaxed));
                    if let Err(error) = job.finish(if failed || stream_failed { crate::jobs::State::Failed } else { crate::jobs::State::Done }, if stream_failed { "stream_failed" } else if failed { "http_error" } else { "completed" }) {
                        crate::jobs::warn_unavailable(&error);
                    }
                }
                None
            }
        }
    });
    Response::from_parts(parts, Body::from_stream(stream))
}

async fn activity_view(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(state.activity.view(activity::now_ms()))
}

/// What a request handler learned about its request, for the activity record.
#[derive(Default)]
struct Note {
    asked: String,
    woke: bool,
    /// Set when the handler answered without a relayed engine response (the warm-up endpoint).
    served: Option<(String, String)>,
    /// Chain members passed over or failed on the way to the answer, with the reason for each.
    tried: Vec<String>,
    /// What an engine said when it failed, in its own words.
    detail: Option<String>,
    bytes: u64,
    stream: bool,
    structured: bool,
    activity: String,
    source: Option<String>,
    forwarded_by: Option<String>,
    via_augur: bool,
}

/// Cuts text to `max` characters for the record, on a character boundary.
fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None => text.to_string(),
    }
}

/// What a path under /v1 is for, in plain words.
fn activity_of(kind: &str) -> String {
    match kind {
        "chat/completions" | "completions" | "responses" | "messages" => "chat",
        "embeddings" => "embedding",
        "audio/transcriptions" | "audio/translations" => "transcription",
        "audio/speech" => "speech",
        k if k.starts_with("images/") => "image",
        k => return k.to_string(),
    }
    .to_string()
}

impl Note {
    /// Who sent the request and what for, from its headers: an `x-cogitator-source` or user agent, an optional
    /// `x-cogitator-activity` the sender can set, and whether Augur routed it.
    fn from_request(headers: &axum::http::HeaderMap, caller: &str, kind: &str) -> Note {
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(|v| clip(v, 80)).filter(|v| !v.is_empty());
        let source = text("x-cogitator-source").or_else(|| text("user-agent"));
        let via_augur = caller.to_lowercase().contains("augur")
            || source.as_deref().is_some_and(|s| s.to_lowercase().contains("augur"))
            || headers.contains_key("x-augur-route")
            || headers.contains_key("x-augur-activity");
        Note {
            activity: text("x-cogitator-activity").unwrap_or_else(|| activity_of(kind)),
            source,
            forwarded_by: text(fleet::VIA_HEADER),
            via_augur,
            ..Note::default()
        }
    }
}

impl AppState {
    /// Adds one request to the activity record. The answer's own headers say who served it and why it was refused.
    fn log(&self, caller: &str, class: Class, kind: &str, note: Note, resp: &Response, began: Instant) {
        let text = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(String::from);
        let (host, model) = match (text("x-cogitator-host"), text("x-cogitator-model"), note.served) {
            (Some(h), Some(m), _) => (Some(h), Some(m)),
            (_, _, Some((h, m))) => (Some(h), Some(m)),
            _ => (None, None),
        };
        let (position, of) = match text("x-cogitator-chain-position").as_deref().and_then(|p| p.split(',').next()).and_then(|p| p.split_once('/')) {
            Some((a, b)) => (a.parse().ok(), b.parse().ok()),
            None => (None, None),
        };
        let status = resp.status().as_u16();
        let error = text("x-cogitator-error");
        let degraded = resp.headers().contains_key("x-cogitator-degraded");
        self.activity.record(activity::Event {
            at_ms: activity::now_ms().saturating_sub(began.elapsed().as_millis() as u64),
            caller: caller.to_string(),
            low: class == Class::Low,
            kind: kind.to_string(),
            asked: note.asked,
            host,
            model,
            status,
            outcome: activity::outcome_of(status, error.as_deref(), degraded).to_string(),
            error,
            ms: began.elapsed().as_millis() as u64,
            woke: note.woke,
            degraded,
            class: match class {
                Class::Interactive => "interactive",
                Class::Normal => "normal",
                Class::Low => "low",
            }
            .to_string(),
            via_augur: note.via_augur,
            activity: if note.activity.is_empty() { activity_of(kind) } else { note.activity },
            source: note.source,
            forwarded_by: note.forwarded_by,
            position,
            of,
            tried: note.tried,
            detail: note.detail,
            bytes: note.bytes,
            stream: note.stream,
            structured: note.structured,
        });
    }

}

fn record_share_usage(keys: &Mutex<KeyCache>, device: &str, grant: Option<&cogitator_core::keys::ShareGrant>) {
    let mut keys = keys.lock().unwrap();
    keys.refresh();
    if let Err(err) = keys.store.seen(device, grant)
        && !matches!(err, cogitator_core::keys::KeyError::ShareNotFound)
    {
        tracing::warn!("could not record share usage");
    }
}

async fn vram_view(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(vram_doc(&state))
}

/// This machine and every peer, for the fleet map: names, whether each is up, what it serves and its memory.
async fn hosts(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "self": {
            "name": state.fleet.name(),
            "ledger": state.manager.view(),
            "vram": vram_doc(&state),
            "roles": state.manager.role_names().into_iter().map(|(name, chain)| {
                let refuses = state.fleet.refuses_degrade(&name);
                json!({"name": name, "chain": chain, "refuses_degrade": refuses})
            }).collect::<Vec<_>>(),
        },
        "peers": state.fleet.peer_view(),
    }))
}

/// Fields that tick every second and would make every snapshot look new.
const CLOCKS: [&str; 4] = ["checked_secs_ago", "idle_secs", "unloads_in_secs", "server_now_ms"];

fn without_clocks(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(m) => serde_json::Value::Object(m.iter().filter(|(k, _)| !CLOCKS.contains(&k.as_str())).map(|(k, v)| (k.clone(), without_clocks(v))).collect()),
        serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(without_clocks).collect()),
        other => other.clone(),
    }
}

struct Pulse {
    state: AppState,
    tick: u64,
    last: Option<String>,
    catalog: serde_json::Value,
}

/// One long answer that carries the fleet, the install requests and the catalog. A snapshot goes out the moment anything
/// besides a clock changes, and every five seconds regardless so the clocks stay fresh and a dead connection shows quickly.
async fn stream(State(state): State<AppState>) -> Response {
    let pulse = Pulse { state, tick: 0, last: None, catalog: json!({"models": []}) };
    let body = futures_util::stream::unfold(pulse, |mut p| async move {
        loop {
            if p.tick > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            if p.tick % 5 == 0 {
                p.catalog = catalog(State(p.state.clone())).await.0;
            }
            p.tick += 1;
            let doc = json!({
                "hosts": hosts(State(p.state.clone())).await.0,
                "installs": json!({"requests": p.state.installs.list()}),
                "catalog": p.catalog,
                "activity": p.state.activity.view(activity::now_ms()),
            });
            let steady = without_clocks(&doc).to_string();
            let changed = p.last.as_deref() != Some(steady.as_str());
            p.last = Some(steady);
            if changed || p.tick % 5 == 1 {
                let frame = bytes::Bytes::from(format!("data: {doc}\n\n"));
                return Some((Ok::<_, std::convert::Infallible>(frame), p));
            }
        }
    });
    let mut resp = Response::new(Body::from_stream(body));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-transform"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

/// Handles another program's request for a memory lease. The response is sent once the video memory is free, or names
/// what is holding it.
async fn lease_request(State(state): State<AppState>, body: Result<Json<LeaseRequest>, axum::extract::rejection::JsonRejection>) -> Response {
    let Ok(Json(request)) = body else { return error(StatusCode::BAD_REQUEST, "bad_request", "send a JSON body with a holder and vram_mb or ram_mb") };
    let (vram_mb, ram_mb) = (request.vram_mb, request.ram_mb);
    match state.manager.request_lease(request).await {
        Ok(lease) => Json(lease).into_response(),
        Err(e) => {
            let elsewhere = if matches!(e, LeaseError::Refused { .. }) { machines_with_room(&state.fleet.peer_view(), vram_mb, ram_mb) } else { Vec::new() };
            lease_error(e, elsewhere)
        }
    }
}

/// The other machines that could lend this much video memory now, most room first. Empty when the request is for
/// system memory only.
fn machines_with_room(peers: &[serde_json::Value], vram_mb: u64, ram_mb: u64) -> Vec<serde_json::Value> {
    if vram_mb == 0 {
        return Vec::new();
    }
    let mut found: Vec<(u64, serde_json::Value)> = peers
        .iter()
        .filter(|peer| peer["up"] == true)
        .filter_map(|peer| {
            let ledger = &peer["ledger"];
            let free = ledger["lendable_mb"].as_u64()?;
            let need = if ledger["platform"]["unified"] == true { vram_mb.saturating_add(ram_mb) } else { vram_mb };
            (free >= need).then(|| (free, json!({"name": peer["name"], "url": peer["url"], "lendable_mb": free})))
        })
        .collect();
    found.sort_by_key(|(free, _)| std::cmp::Reverse(*free));
    found.into_iter().map(|(_, peer)| peer).collect()
}

async fn lease_status(State(state): State<AppState>) -> Response {
    Json(state.manager.lease_status()).into_response()
}

async fn lease_renew(State(state): State<AppState>, Path(id): Path<String>, body: Option<Json<Renewal>>) -> Response {
    match state.manager.renew_lease(&id, &body.map(|Json(renewal)| renewal).unwrap_or_default()) {
        Ok(lease) => Json(lease).into_response(),
        Err(e) => lease_error(e, Vec::new()),
    }
}

async fn lease_release(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.manager.release_lease(&id) {
        Ok(lease) => Json(lease).into_response(),
        Err(e) => lease_error(e, Vec::new()),
    }
}

fn lease_error(e: LeaseError, elsewhere: Vec<serde_json::Value>) -> Response {
    match e {
        LeaseError::Invalid(why) => error(StatusCode::BAD_REQUEST, "bad_request", &why),
        LeaseError::NotFound => error(StatusCode::NOT_FOUND, "lease_not_found", "no such lease"),
        LeaseError::Refused { reason, holders } => {
            let mut body = json!({"error": {"message": reason, "type": "cogitator_error", "code": "lease_refused", "holders": holders}});
            if !elsewhere.is_empty() {
                body["error"]["elsewhere"] = json!(elsewhere);
            }
            let mut resp = (StatusCode::CONFLICT, Json(body)).into_response();
            resp.headers_mut().insert("x-cogitator-error", HeaderValue::from_static("lease_refused"));
            resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
            resp
        }
    }
}

async fn unload(State(state): State<AppState>, Json(body): Json<serde_json::Value>) -> Response {
    let Some(model) = body.get("model").and_then(|m| m.as_str()) else {
        return error(StatusCode::BAD_REQUEST, "missing_model", "request needs a model field");
    };
    match state.manager.unload(model).await {
        crate::manager::Unload::Done => Json(json!({"unloaded": model})).into_response(),
        crate::manager::Unload::NotLoaded => error(StatusCode::CONFLICT, "not_loaded", "that model is not loaded"),
        crate::manager::Unload::Busy => error(StatusCode::CONFLICT, "busy", "that model has requests in flight"),
        crate::manager::Unload::Resident => error(StatusCode::CONFLICT, "resident", "that service is always on; it is not unloaded by hand"),
    }
}

fn resolve_error(e: ResolveError) -> Response {
    let (status, code) = match &e {
        ResolveError::BadInput(_) => (StatusCode::BAD_REQUEST, "bad_input"),
        ResolveError::NotFound(_) => (StatusCode::NOT_FOUND, "page_not_found"),
        ResolveError::Upstream(_) => (StatusCode::BAD_GATEWAY, "upstream_error"),
        ResolveError::Changed(_) => (StatusCode::CONFLICT, "page_changed"),
        ResolveError::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_entry"),
    };
    error(status, code, &e.to_string())
}

/// What each machine could hold: this one and every peer whose memory is visible.
fn budgets(state: &AppState, class: Class) -> Vec<HostBudget> {
    let me = state.manager.view();
    let priorities = ["text", "vision", "speech", "embedding"].into_iter().filter_map(|kind| state.manager.template_priority(kind).map(|p| (kind.to_string(), p))).collect();
    let mut out = vec![HostBudget { name: state.fleet.name().to_string(), up: true, budget_mb: me.budget_mb, free_mb: me.free_mb, loaded: Some(state.manager.loaded_entries()), class, priorities }];
    for p in state.fleet.peer_view() {
        out.push(HostBudget {
            name: p["name"].as_str().unwrap_or("peer").to_string(),
            up: p["up"].as_bool().unwrap_or(false),
            budget_mb: p["ledger"]["budget_mb"].as_u64().unwrap_or(0),
            free_mb: p["ledger"]["free_mb"].as_u64().unwrap_or(0),
            ..Default::default()
        });
    }
    out
}

/// Every machine as the model browser judges it: this one and each peer, with what each reports about its hardware.
pub(crate) fn host_specs(state: &AppState) -> Vec<crate::fit::HostSpec> {
    let spec = |name: String, up: bool, this: bool, ledger: &serde_json::Value, url: Option<String>| {
        let platform: Option<crate::platform::Platform> = serde_json::from_value(ledger["platform"].clone()).ok();
        crate::fit::HostSpec {
            name,
            up,
            this_machine: this,
            budget_mb: ledger["budget_mb"].as_u64().unwrap_or(0),
            free_mb: ledger["free_mb"].as_u64().unwrap_or(0),
            ram_mb: platform.as_ref().map_or(0, |p| p.ram_mb),
            unified: platform.as_ref().is_some_and(|p| p.unified),
            backend: platform.as_ref().map_or("unknown", |p| p.backend.as_str()).to_string(),
            os: platform.as_ref().map(|p| p.os.clone()).unwrap_or_default(),
            arch: platform.as_ref().map(|p| p.arch.clone()).unwrap_or_default(),
            gpu: platform.as_ref().and_then(|p| p.gpu.clone()),
            platform_known: platform.is_some(),
            url,
        }
    };
    let mut out = vec![spec(state.fleet.name().to_string(), true, true, &json!(state.manager.view()), None)];
    for p in state.fleet.peer_view() {
        out.push(spec(p["name"].as_str().unwrap_or("peer").to_string(), p["up"].as_bool().unwrap_or(false), false, &p["ledger"], p["url"].as_str().map(str::to_string)));
    }
    out
}

/// Live search over Hugging Face, judged for this fleet. Changes nothing.
async fn browse_search(State(state): State<AppState>, axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let q = crate::browse::SearchQuery::from_map(&params);
    match state.browse.search(&state.hf, &q, &host_specs(&state)).await {
        Ok(page) => Json(json!(page)).into_response(),
        Err(e) => resolve_error(e),
    }
}

/// One model page: its quants ranked for a machine and a context size. Changes nothing.
async fn browse_model(State(state): State<AppState>, axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let Some(repo) = params.get("repo") else {
        return error(StatusCode::BAD_REQUEST, "missing_repo", "request needs a repo field");
    };
    let ctx = params.get("ctx").and_then(|c| c.parse::<u64>().ok()).unwrap_or(8192).clamp(512, 1_048_576);
    let host = params.get("host").map(String::as_str).unwrap_or("");
    match state.browse.detail(&state.hf, repo, &host_specs(&state), host, ctx, state.manager.data_dir()).await {
        Ok(d) => Json(json!(d)).into_response(),
        Err(e) => resolve_error(e),
    }
}

/// Reads a Hugging Face page and judges it for every machine in the fleet. Changes nothing.
async fn resolve_page(State(state): State<AppState>, Extension(class): Extension<Class>, Json(body): Json<serde_json::Value>) -> Response {
    let Some(url) = body.get("url").and_then(|u| u.as_str()) else {
        return error(StatusCode::BAD_REQUEST, "missing_url", "request needs a url field");
    };
    match resolver::resolve(&state.hf, url, &budgets(&state, class), state.manager.data_dir()).await {
        Ok(r) => Json(json!(r)).into_response(),
        Err(e) => resolve_error(e),
    }
}

/// Saves the entry the owner reviewed into the local catalog, with the hashes captured now.
async fn pin_page(State(state): State<AppState>, Json(req): Json<PinRequest>) -> Response {
    match resolver::pin(&state.hf, req, state.manager.data_dir()).await {
        Ok(entry) => (
            StatusCode::CREATED,
            Json(json!({"id": entry.id, "title": entry.title, "revision": entry.revision, "memory_mb": entry.memory_mb, "provenance": entry.provenance})),
        )
            .into_response(),
        Err(e) => resolve_error(e),
    }
}

/// The load gate's state: what the sensors see, who may load now, and what gated engines are still loaded.
async fn gate_view(State(state): State<AppState>) -> Json<serde_json::Value> {
    let Some(gate) = state.manager.gate() else {
        return Json(json!({"enabled": false}));
    };
    let held: Vec<serde_json::Value> = state
        .manager
        .gated_loaded()
        .into_iter()
        .map(|(id, mb, in_flight, left)| json!({"id": id, "memory_mb": mb, "in_flight": in_flight, "unloads_in_secs": left}))
        .collect();
    let mut doc = serde_json::to_value(gate.status()).unwrap_or_else(|_| json!({}));
    doc["enabled"] = json!(true);
    doc["idle_secs_needed"] = json!(gate.config().idle_secs);
    doc["vram_headroom_mb"] = json!(gate.config().headroom_mb(gate.sample().vram_total_mb));
    doc["loaded"] = json!(held);
    doc["pressure"] = json!(state.manager.pressure_status());
    Json(doc)
}

/// Keeps the GPU free for `minutes` (default 60, at most a day): nothing gated loads and idle gated engines unload.
async fn gate_pause(State(state): State<AppState>, body: Option<Json<serde_json::Value>>) -> Response {
    let Some(gate) = state.manager.gate() else {
        return error(StatusCode::CONFLICT, "no_gate", "this machine has no load gate to pause");
    };
    let minutes = body.and_then(|b| b.0.get("minutes").and_then(|m| m.as_u64())).unwrap_or(60).clamp(1, 24 * 60);
    gate.pause(std::time::Duration::from_secs(minutes * 60));
    let unloaded = state.manager.unload_gated_idle().await;
    Json(json!({"paused_secs": gate.paused_for().map(|d| d.as_secs()), "unloaded": unloaded})).into_response()
}

async fn gate_resume(State(state): State<AppState>) -> Response {
    let Some(gate) = state.manager.gate() else {
        return error(StatusCode::CONFLICT, "no_gate", "this machine has no load gate to resume");
    };
    gate.resume();
    Json(json!({"paused_secs": null})).into_response()
}

async fn yield_now(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({"unloaded": state.manager.yield_all().await}))
}

/// The busy probe Augur's pool uses: 200 when idle, 503 when the model has requests in flight.
async fn load_probe(
    State(state): State<AppState>,
    Extension(class): Extension<Class>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(model) = q.get("model") else {
        return error(StatusCode::BAD_REQUEST, "missing_model", "model query parameter required");
    };
    if !state.manager.has_model(model) {
        return error(StatusCode::NOT_FOUND, "model_not_found", "no such model");
    }
    match state.manager.probe(model, class) {
        Probe::Idle(id) => Json(json!({"state": "idle", "serving": id})).into_response(),
        Probe::Loadable(id) => Json(json!({"state": "loadable", "serving": id})).into_response(),
        Probe::Busy => error(StatusCode::SERVICE_UNAVAILABLE, "busy", "model is busy"),
    }
}

/// The `model` a request asks for: a JSON field, or the `model` field of a multipart form (audio uploads).
fn model_of(content_type: Option<&str>, body: &[u8]) -> Option<String> {
    let ct = content_type.unwrap_or("");
    if ct.starts_with("multipart/form-data") {
        let needle = b"name=\"model\"";
        let at = body.windows(needle.len()).position(|w| w == needle)?;
        let rest = &body[at + needle.len()..];
        let start = rest.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
        let value = &rest[start..];
        let end = value.windows(2).position(|w| w == b"\r\n").unwrap_or(value.len());
        let text = std::str::from_utf8(&value[..end]).ok()?.trim();
        return (!text.is_empty()).then(|| text.to_string());
    }
    serde_json::from_slice::<serde_json::Value>(body).ok().and_then(|v| v.get("model").and_then(|m| m.as_str().map(String::from)))
}

/// Routes an OpenAI-style request to the engine that serves its `model`, streaming the answer back.
/// Reaches the own API of an engine marked `passthrough`, for services with no `model` field in their requests.
/// The engine loads if it is not up, and the answer says which engine served it.
async fn app_proxy(State(state): State<AppState>, Extension(class): Extension<Class>, Extension(Caller(caller)): Extension<Caller>, Path((id, rest)): Path<(String, String)>, req: Request) -> Response {
    let began = Instant::now();
    let mut note = Note { asked: id.clone(), ..Note::default() };
    let kind = format!("app/{id}");
    let resp = app_proxy_run(&state, class, id, rest, req, &mut note).await;
    state.log(&caller, class, &kind, note, &resp, began);
    resp
}

async fn app_proxy_run(state: &AppState, class: Class, id: String, rest: String, req: Request, note: &mut Note) -> Response {
    let Some(cfg) = state.manager.engine_config(&id).filter(|c| c.passthrough) else {
        return error(StatusCode::NOT_FOUND, "model_not_found", "no such service");
    };
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "request body too large"),
    };
    let headers = fleet::app_headers(&parts.headers);
    let raw_rest = parts.uri.path().strip_prefix("/v1/cogitator/app/").and_then(|path| path.split_once('/')).map_or(rest.as_str(), |(_, rest)| rest);
    let query = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    let path = format!("/{rest}{query}");
    let of = cfg.backups.len() + 1;
    let was_loaded = state.manager.is_loaded(&id);
    let failure = match state.manager.ensure_loaded(&id, class).await {
        Ok(lease) => {
            note.woke = !was_loaded;
            let response = if cfg.backups.is_empty() && !parts.headers.contains_key(fleet::VIA_HEADER) {
                send_local(state, &parts, &bytes, &path, &lease).await
            } else {
                let upstream = state.manager.http().request(parts.method.clone(), format!("http://127.0.0.1:{}/{raw_rest}{query}", lease.port))
                    .headers(headers.clone()).body(bytes.clone());
                tokio::select! {
                    biased;
                    _ = lease.preempted() => Err(LoadError::Preempted(lease.retry_after())),
                    response = upstream.send() => response.map_err(|e| LoadError::StartFailed(e.to_string())),
                }
            };
            match response {
                Ok(resp) => {
                    let served = Served { host: state.fleet.name().to_string(), model: id, position: 1, of, degraded: false };
                    return relay(resp, Some(lease), served);
                }
                Err(e) => {
                    tracing::error!(model = %id, error = %e, "service request failed");
                    if lease.is_preempted() {
                        preempted(lease.retry_after())
                    } else {
                        drop(lease);
                        state.manager.report_dead(&id).await;
                        error(StatusCode::BAD_GATEWAY, "engine_error", "service did not answer")
                    }
                }
            }
        }
        Err(e) => load_error(e, &id),
    };
    if parts.headers.contains_key(fleet::VIA_HEADER) {
        return failure;
    }
    for (i, member) in cfg.backups.iter().enumerate() {
        let (name, Some(peer_name)) = split_member(member) else { continue };
        let Some(peer) = state.fleet.peer(peer_name).filter(|peer| peer.is_up()) else { continue };
        let path = format!("/v1/cogitator/app/{name}/{raw_rest}{query}");
        let hold = state.manager.hold(member);
        let gone = peer.watch_down();
        match state.fleet.forward_stamped(peer, parts.method.clone(), &path, headers.get(header::CONTENT_TYPE), bytes.clone(), class, &headers).await {
            Ok(resp) if !resp.status().is_server_error() => {
                let served = Served { host: peer_name.to_string(), model: name.to_string(), position: i + 2, of, degraded: true };
                return relay_until(resp, hold, served, Some(gone));
            }
            Ok(resp) => note.tried.push(format!("{peer_name}/{name}: answered {}", resp.status().as_u16())),
            Err(e) => {
                note.tried.push(format!("{peer_name}/{name}: {e}"));
                state.fleet.mark_down(peer, "service request could not reach the peer");
            }
        }
    }
    failure
}

async fn proxy(State(state): State<AppState>, Extension(class): Extension<Class>, Extension(Caller(caller)): Extension<Caller>, req: Request) -> Response {
    let began = Instant::now();
    let kind = req.uri().path().strip_prefix("/v1/").unwrap_or("").to_string();
    let private = crate::jobs::current().suppress_summary;
    let mut note = if private { Note::default() } else { Note::from_request(req.headers(), &caller, &kind) };
    let resp = proxy_run(&state, class, &caller, req, &mut note).await;
    if private {
        note.tried.clear();
        note.detail = None;
    }
    state.log(&caller, class, &kind, note, &resp, began);
    resp
}

async fn proxy_run(state: &AppState, class: Class, caller: &str, req: Request, note: &mut Note) -> Response {
    let (parts, body) = req.into_parts();
    let upload = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("multipart/form-data"));
    let bytes = match axum::body::to_bytes(body, if upload { MAX_UPLOAD } else { MAX_BODY }).await {
        Ok(b) => b,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "request body too large"),
    };
    let shared = parts.extensions.get::<share::ValidatedModel>();
    let model = shared
        .map(|model| model.0.id.clone())
        .or_else(|| model_of(parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), &bytes));
    let Some(model) = model else {
        return error(StatusCode::BAD_REQUEST, "missing_model", "request needs a model field");
    };
    // One line per request, so what keeps an engine loaded can be traced to the key that asked for it.
    tracing::info!(%caller, %model, path = %parts.uri.path(), low = (class == Class::Low), "request");
    note.asked = model.clone();
    if let Some(id) = crate::jobs::current().parent_id.and_then(|id| id.split_once(':').map(|(_, local)| local.to_string()))
        && let Ok(log) = state.manager.jobs()
    {
        let _ = log.patch(&id, |job| job.model = Some(crate::jobs::metadata_line(&model)));
    }
    note.bytes = bytes.len() as u64;
    if !upload
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        note.stream = v["stream"].as_bool().unwrap_or(false);
        note.structured = v.get("response_format").is_some_and(|x| !x.is_null());
    }
    let bytes = if upload {
        bytes
    } else {
        fleet::with_defaults(parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), &bytes, &state.manager.role_defaults(&model))
    };
    // An answer from a role is read in full before it is passed on, so an empty one can go to the next member.
    let check_empty = !note.stream && parts.uri.path() == "/v1/chat/completions" && state.manager.is_role(&model);

    let exact = shared.is_some_and(|model| model.0.kind == GrantKind::Model && state.manager.is_role(&model.0.id));
    let chain = if let Some(shared) = shared {
        share::candidates(state, &shared.0)
    } else if model.contains('@') {
        vec![model.clone()]
    } else {
        state.manager.candidates(&model)
    };
    if shared.is_some() && chain.is_empty() {
        return error(StatusCode::NOT_FOUND, "model_not_found", "no such model");
    }
    if model.contains('@') && split_member(&model).1.is_none_or(|peer| state.fleet.peer(peer).is_none()) {
        return error(StatusCode::NOT_FOUND, "model_not_found", "no such model");
    }
    let remote = chain.iter().any(|m| split_member(m).1.is_some());
    if !exact && parts.method == "POST" && parts.uri.path() == "/v1/embeddings" && state.manager.is_spread(&model) && !chain.is_empty() {
        return embedding_spread::run(state, class, &parts, bytes, &model, chain, note).await;
    }
    if exact || remote || state.fleet.refuses_degrade(&model) || state.manager.is_spread(&model) {
        return proxy_chain(state, class, &parts, bytes, &model, chain, check_empty, note).await;
    }

    let path = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let mut failed: Vec<String> = Vec::new();
    for member in &chain {
        if let Some(field) = state.manager.rejected_field(member, &bytes) {
            note.tried.push(format!("{}/{member}: skipped, it cannot serve `{field}`", state.fleet.name()));
            failed.push(member.clone());
        }
    }
    if !chain.is_empty() && failed.len() == chain.len() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "unsupported_request", &format!("no model in the chain for {model} can serve this request ({})", note.tried.join("; ")));
    }
    let mut cut = None;
    let mut emptied = false;
    let loaded = state.manager.loaded_ids();
    let (lease, served_by, resp) = loop {
        let (lease, served_by) = match state.manager.ensure_candidates_except(&chain, class, &failed).await {
            Ok(l) => l,
            Err(_) if emptied => return empty_reply(&model, note),
            Err(LoadError::NotFound) if !failed.is_empty() => {
                if let Some(secs) = cut {
                    return preempted(secs);
                }
                return error(StatusCode::BAD_GATEWAY, "engine_error", "engine did not answer");
            }
            Err(e) => return cut.map_or_else(|| load_error(e, &model), preempted),
        };
        let mut result = send_local(state, &parts, &bytes, path, &lease).await;
        // An elastic guest that stepped aside for video memory gets the memory: idle models unload, warm ones included,
        // and the request goes in once more. A low-class caller never evicts anything.
        if class != Class::Low
            && state.manager.is_elastic(&served_by)
            && matches!(&result, Ok(resp) if resp.status() == StatusCode::SERVICE_UNAVAILABLE)
            && state.manager.make_room_for_guest(&served_by).await
        {
            result = send_local(state, &parts, &bytes, path, &lease).await;
        }
        match result {
            // A server error from one engine goes to the next member while there is one; the last is relayed as it is.
            Ok(resp) if resp.status().is_server_error() && failed.len() + 1 < chain.len() => {
                let status = resp.status().as_u16();
                let said = if crate::jobs::current().suppress_summary { String::new() } else { clip(&resp.text().await.unwrap_or_default(), 300) };
                note.tried.push(format!("{}/{served_by}: answered {status}{}", state.fleet.name(), if said.is_empty() { String::new() } else { format!(" ({said})") }));
                note.detail = Some(said);
                drop(lease);
                failed.push(served_by);
            }
            Ok(resp) if check_empty && resp.status().is_success() => {
                let position = chain.iter().position(|m| *m == served_by).map_or(1, |i| i + 1);
                let served = Served { host: state.fleet.name().to_string(), model: served_by.clone(), position, of: chain.len().max(1), degraded: position > 1 };
                let head = relay_head(&resp, served);
                let read = tokio::select! {
                    biased;
                    _ = lease.preempted() => None,
                    bytes = resp.bytes() => bytes.ok(),
                };
                match read {
                    Some(text) if !is_empty_reply(&text) => {
                        note.woke = !loaded.contains(&served_by);
                        return head.body(Body::from(text)).unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "engine_error", "bad engine response"));
                    }
                    Some(_) => {
                        emptied = true;
                        note.tried.push(format!("{}/{served_by}: answered with no text", state.fleet.name()));
                    }
                    None => {
                        if lease.is_preempted() {
                            cut = Some(lease.retry_after());
                        }
                        note.tried.push(format!("{}/{served_by}: the answer was cut off", state.fleet.name()));
                    }
                }
                drop(lease);
                failed.push(served_by);
                if failed.len() >= chain.len() {
                    return if emptied { empty_reply(&model, note) } else { cut.map_or_else(|| error(StatusCode::BAD_GATEWAY, "engine_error", "engine did not answer"), preempted) };
                }
            }
            Ok(resp) => break (lease, served_by, resp),
            Err(e) => {
                tracing::error!(%model, served_by = %served_by, error = %e, "engine request failed");
                if lease.is_preempted() {
                    cut = Some(lease.retry_after());
                    failed.push(served_by);
                    continue;
                }
                // The ledger believed this engine was running. Free it so it starts fresh, and try the next in the chain.
                drop(lease);
                state.manager.report_dead(&served_by).await;
                failed.push(served_by);
            }
        }
    };
    note.woke = !loaded.contains(&served_by);
    let position = chain.iter().position(|m| *m == served_by).map_or(1, |i| i + 1);
    let served = Served { host: state.fleet.name().to_string(), model: served_by, position, of: chain.len().max(1), degraded: position > 1 };
    relay(resp, Some(lease), served)
}

async fn send_local(
    state: &AppState,
    parts: &axum::http::request::Parts,
    bytes: &axum::body::Bytes,
    path: &str,
    lease: &Lease,
) -> Result<reqwest::Response, LoadError> {
    let url = format!("http://127.0.0.1:{}{}", lease.port, path);
    let content_type = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok());
    let body = match state.manager.upstream_model(lease.id()) {
        Some(model) => fleet::with_model(content_type, bytes, &model).unwrap_or_else(|| bytes.clone()),
        None => bytes.clone(),
    };
    let body = fleet::with_defaults(content_type, &body, &state.manager.body_defaults(lease.id()));
    let mut upstream = state.manager.http().request(parts.method.clone(), url).body(body);
    if let Some(ct) = parts.headers.get(header::CONTENT_TYPE) {
        upstream = upstream.header(header::CONTENT_TYPE, ct);
    }
    tokio::select! {
        biased;
        _ = lease.preempted() => Err(LoadError::Preempted(lease.retry_after())),
        response = upstream.send() => response.map_err(|e| LoadError::StartFailed(e.to_string())),
    }
}

/// A successful chat answer with nothing in it: no text, no tool call, no refusal, no audio, and no log probabilities
/// (a caller that asks for those reads the probabilities rather than the text).
fn is_empty_reply(body: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else { return false };
    let Some(choices) = v["choices"].as_array().filter(|c| !c.is_empty()) else { return false };
    choices.iter().all(|choice| {
        let message = &choice["message"];
        message.is_object()
            && choice["logprobs"].is_null()
            && (message["content"].is_null() || message["content"].as_str().is_some_and(|s| s.trim().is_empty()))
            && message["tool_calls"].as_array().is_none_or(Vec::is_empty)
            && message["function_call"].is_null()
            && message["refusal"].is_null()
            && message["audio"].is_null()
    })
}

fn empty_reply(asked: &str, note: &Note) -> Response {
    error(StatusCode::BAD_GATEWAY, "empty_reply", &format!("no model tried for {asked} returned any text ({})", note.tried.join("; ")))
}

/// Which link of a chain answered, reported back in response headers.
struct Served {
    host: String,
    model: String,
    position: usize,
    of: usize,
    degraded: bool,
}

#[derive(Clone, Default)]
struct StreamFailure(Arc<std::sync::atomic::AtomicBool>);

/// Streams an upstream answer back with the headers that say who served it. Whatever must outlive the request (a
/// local lease, an in-flight count) rides inside the stream, so the model stays pinned until the client has read the last byte.
fn relay<H: Send + 'static>(resp: reqwest::Response, held: H, served: Served) -> Response {
    relay_until(resp, held, served, None)
}

fn relay_head(resp: &reqwest::Response, served: Served) -> axum::http::response::Builder {
    let mut out = Response::builder().status(resp.status());
    if let Ok(v) = HeaderValue::from_str(&served.model) {
        out = out.header("x-cogitator-model", v);
    }
    if let Ok(v) = HeaderValue::from_str(&served.host) {
        out = out.header("x-cogitator-host", v);
    }
    out = out.header("x-cogitator-chain-position", format!("{}/{}", served.position, served.of));
    if served.degraded {
        out = out.header("x-cogitator-degraded", "true");
    }
    if let Some(ct) = resp.headers().get(header::CONTENT_TYPE) {
        out = out.header(header::CONTENT_TYPE, ct);
    }
    for name in ["x-cogitator-error", "x-cogitator-retry", "retry-after"] {
        if let Some(value) = resp.headers().get(name) {
            out = out.header(name, value);
        }
    }
    out
}

/// Like `relay`, and the stream ends cleanly when `gone` fires (the peer it comes from was marked down), so a client is not
/// left hanging on a machine that has vanished mid-answer.
fn relay_until<H: Send + 'static>(resp: reqwest::Response, held: H, served: Served, gone: Option<tokio::sync::watch::Receiver<u64>>) -> Response {
    let out = relay_head(&resp, served);
    let failure = StreamFailure::default();
    let gone_failure = failure.clone();
    let ended = async move {
        match gone {
            Some(mut rx) => {
                let _ = rx.changed().await;
                gone_failure.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            None => std::future::pending::<()>().await,
        }
    };
    let body_failure = failure.clone();
    let stream = resp.bytes_stream().take_until(ended).take_while(move |chunk| {
        if let Err(e) = chunk {
            body_failure.0.store(true, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!(error = %e, "upstream stream ended after an engine failure or preemption");
        }
        std::future::ready(chunk.is_ok())
    }).map(move |chunk| {
        let _held = &held;
        chunk
    });
    let mut response = out.body(Body::from_stream(stream)).unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "engine_error", "bad engine response"));
    response.extensions_mut().insert(failure);
    response
}

/// Serves a chain that names other machines (or whose role refuses a weaker model) one link at a time:
/// a local model through the arbiter, a peer by forwarding. A request that another Cogitator already forwarded
/// is served from local models only.
async fn proxy_chain(
    state: &AppState,
    class: Class,
    parts: &axum::http::request::Parts,
    bytes: axum::body::Bytes,
    asked: &str,
    mut chain: Vec<String>,
    check_empty: bool,
    note: &mut Note,
) -> Response {
    let fleet = &state.fleet;
    let forwarded = parts.headers.contains_key(fleet::VIA_HEADER);
    let exact = parts.extensions.get::<share::ValidatedModel>().is_some_and(|model| model.0.kind == GrantKind::Model);
    let refuse = !exact && fleet.refuses_degrade(asked);
    let content_type = parts.headers.get(header::CONTENT_TYPE);
    let ct_text = content_type.and_then(|v| v.to_str().ok());
    let path = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let primary = split_member(&chain[0]).0.to_string();
    let of = chain.len();
    // A served-name request (`laya:pilot`) keeps its name when it is handed to a peer, because the name picks the adapter.
    let keep_name = state.manager.engine_serving(asked);
    if !exact && state.manager.is_spread(asked) {
        state.manager.order_by_load(&mut chain);
    }
    let mut cut = None;
    let mut emptied = false;
    let loaded = state.manager.loaded_ids();

    for (i, member) in chain.iter().enumerate() {
        let (name, peer) = split_member(member);
        let degraded = name != primary;
        if degraded && refuse {
            note.tried.push(format!("{name}: refused, the role does not allow a different model"));
            break;
        }
        let served = |host: &str, model: &str| Served { host: host.to_string(), model: model.to_string(), position: i + 1, of, degraded };
        match peer {
            None => {
                if let Some(field) = state.manager.rejected_field(name, &bytes) {
                    note.tried.push(format!("{}/{name}: skipped, it cannot serve `{field}`", fleet.name()));
                    continue;
                }
                let local_hold = state.manager.hold(name);
                let lease = match state.manager.ensure_loaded(name, class).await {
                    Ok(l) => l,
                    Err(e) => {
                        if let LoadError::Preempted(secs) = &e {
                            cut = Some(*secs);
                        }
                        note.tried.push(format!("{}/{name}: {e}", fleet.name()));
                        continue;
                    }
                };
                let mut result = send_local(state, parts, &bytes, path, &lease).await;
                // An elastic guest that stepped aside for video memory (and could not hand the request to a server on
                // another machine) gets the memory: idle models unload, warm ones included, and the request goes in once
                // more. A low-class caller never evicts anything.
                if class != Class::Low
                    && state.manager.is_elastic(name)
                    && matches!(&result, Ok(resp) if resp.status() == StatusCode::SERVICE_UNAVAILABLE)
                    && state.manager.make_room_for_guest(name).await
                {
                    result = send_local(state, parts, &bytes, path, &lease).await;
                }
                match result {
                    // An elastic engine that has stepped aside answers 503: try the next member, and leave the engine running.
                    Ok(resp) if resp.status() == StatusCode::SERVICE_UNAVAILABLE && state.manager.is_elastic(name) => {
                        drop(lease);
                        note.tried.push(format!("{}/{name}: stepped aside", fleet.name()));
                    }
                    // An engine that fails with a server error has not answered the request: the next member gets it. The
                    // last member's failure is relayed as it is, with the engine's own words kept for the record.
                    Ok(resp) if resp.status().is_server_error() => {
                        let status = resp.status();
                        let content_type = resp.headers().get(header::CONTENT_TYPE).cloned();
                        let text = resp.bytes().await.unwrap_or_default();
                        let said = if crate::jobs::current().suppress_summary { String::new() } else { clip(&String::from_utf8_lossy(&text), 300) };
                        note.tried.push(format!("{}/{name}: answered {}{}", fleet.name(), status.as_u16(), if said.is_empty() { String::new() } else { format!(" ({said})") }));
                        note.detail = Some(said);
                        drop(lease);
                        if i + 1 < chain.len() {
                            continue;
                        }
                        let mut out = Response::builder().status(status);
                        if let Some(ct) = content_type {
                            out = out.header(header::CONTENT_TYPE, ct);
                        }
                        let s = served(fleet.name(), name);
                        out = out.header("x-cogitator-model", s.model.as_str()).header("x-cogitator-host", s.host.as_str());
                        out = out.header("x-cogitator-chain-position", format!("{}/{}", s.position, s.of));
                        return out.body(Body::from(text)).unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "engine_error", "bad engine response"));
                    }
                    Ok(resp) if check_empty && resp.status().is_success() => {
                        let head = relay_head(&resp, served(fleet.name(), name));
                        let read = tokio::select! {
                            biased;
                            _ = lease.preempted() => None,
                            bytes = resp.bytes() => bytes.ok(),
                        };
                        match read {
                            Some(text) if !is_empty_reply(&text) => {
                                note.woke = !loaded.iter().any(|l| l == name);
                                return head.body(Body::from(text)).unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "engine_error", "bad engine response"));
                            }
                            Some(_) => {
                                emptied = true;
                                note.tried.push(format!("{}/{name}: answered with no text", fleet.name()));
                            }
                            None => {
                                if lease.is_preempted() {
                                    cut = Some(lease.retry_after());
                                }
                                note.tried.push(format!("{}/{name}: the answer was cut off", fleet.name()));
                            }
                        }
                    }
                    Ok(resp) => {
                        note.woke = !loaded.iter().any(|l| l == name);
                        return relay(resp, (Some(lease), local_hold), served(fleet.name(), name));
                    }
                    Err(e) => {
                        tracing::error!(model = %name, error = %e, "engine request failed");
                        if lease.is_preempted() {
                            cut = Some(lease.retry_after());
                            note.tried.push(format!("{}/{name}: preempted", fleet.name()));
                            continue;
                        }
                        drop(lease);
                        state.manager.report_dead(name).await;
                        note.detail = Some(clip(&e.to_string(), 300));
                        note.tried.push(format!("{}/{name}: engine did not answer", fleet.name()));
                    }
                }
            }
            Some(peer_name) => {
                if forwarded {
                    note.tried.push(format!("{peer_name}/{name}: skipped, this request was already forwarded once"));
                    continue;
                }
                let Some(peer) = fleet.peer(peer_name) else { continue };
                if !peer.is_up() {
                    note.tried.push(format!("{peer_name}/{name}: peer is down"));
                    continue;
                }
                let body = if keep_name.as_deref() == Some(name) {
                    bytes.clone()
                } else {
                    let Some(body) = fleet::with_model(ct_text, &bytes, name) else {
                        return error(StatusCode::BAD_REQUEST, "bad_request", "request body could not be forwarded");
                    };
                    body
                };
                let hold = state.manager.hold(member);
                let gone = peer.watch_down();
                match fleet.forward_stamped(peer, parts.method.clone(), path, content_type, body, class, &parts.headers).await {
                    Ok(resp) if check_empty && resp.status().is_success() => {
                        let model = resp.headers().get("x-cogitator-model").and_then(|v| v.to_str().ok()).unwrap_or(name).to_string();
                        let head = relay_head(&resp, served(peer_name, &model));
                        let mut gone = gone;
                        let read = tokio::select! {
                            biased;
                            _ = gone.changed() => None,
                            bytes = resp.bytes() => bytes.ok(),
                        };
                        match read {
                            Some(text) if !is_empty_reply(&text) => {
                                return head.body(Body::from(text)).unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "engine_error", "bad engine response"));
                            }
                            Some(_) => {
                                emptied = true;
                                note.tried.push(format!("{peer_name}/{name}: answered with no text"));
                            }
                            None => note.tried.push(format!("{peer_name}/{name}: the answer was cut off")),
                        }
                    }
                    Ok(resp) if !fleet::should_fail_over(resp.status().as_u16()) => {
                        let model = resp.headers().get("x-cogitator-model").and_then(|v| v.to_str().ok()).unwrap_or(name).to_string();
                        return relay_until(resp, hold, served(peer_name, &model), Some(gone));
                    }
                    Ok(resp) => {
                        if resp.headers().get("x-cogitator-error").is_some_and(|v| v == "preempted") {
                            cut = Some(resp.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(1));
                        }
                        let status = resp.status().as_u16();
                        if status == 401 || status == 403 {
                            fleet.mark_down(peer, "the peer rejected this host's key");
                        }
                        note.tried.push(format!("{peer_name}/{name}: answered {status}"));
                    }
                    Err(fleet::ForwardError::PeerDown) => {
                        tracing::warn!(peer = %peer_name, "peer went down while the request waited on it");
                        note.tried.push(format!("{peer_name}/{name}: peer went down mid-request"));
                    }
                    Err(e) => {
                        tracing::warn!(peer = %peer_name, error = %e, "peer did not answer");
                        fleet.mark_down(peer, "cannot connect");
                        note.tried.push(format!("{peer_name}/{name}: no answer"));
                    }
                }
            }
        }
    }
    if emptied {
        return empty_reply(asked, note);
    }
    if let Some(secs) = cut {
        return preempted(secs);
    }
    error(StatusCode::SERVICE_UNAVAILABLE, "chain_exhausted", &format!("no machine in the chain could serve {asked} ({})", note.tried.join("; ")))
}

#[cfg(test)]
mod room_tests {
    use super::machines_with_room;
    use serde_json::json;

    #[test]
    fn only_machines_with_enough_room_are_named() {
        let peer = |name: &str, up: bool, lendable: Option<u64>, unified: bool| {
            json!({"name": name, "url": format!("http://{name}.example:8470"), "up": up, "ledger": {"lendable_mb": lendable, "platform": {"unified": unified}}})
        };
        let peers = [peer("small", true, Some(6000), false), peer("large", true, Some(20000), false), peer("down", false, Some(20000), false), peer("older", true, None, false), peer("shared", true, Some(9000), true)];
        let names = |vram, ram| machines_with_room(&peers, vram, ram).iter().map(|m| m["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(8000, 0), ["large", "shared"]);
        assert_eq!(names(8000, 4000), ["large"]);
        assert!(names(0, 4000).is_empty());
    }
}
