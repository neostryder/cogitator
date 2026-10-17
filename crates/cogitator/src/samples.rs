//! Local model samples. Downloads use exact host names, checked again at every redirect, and file signatures rather than extensions.
//!
//! `GET /api/v1/media/samples?model=<id>` returns `{samples: [{hash, kind, nsfw, prompt, origin}], blur, mature_threshold}`. `GET /api/v1/media/sample/<hash>` serves bytes and supports one byte range. `POST /api/v1/media/samples/fetch` accepts `{model_id, references: [{url, kind, nsfw?, nsfw_level?, prompt?, origin}]}` and returns `{queued}` with status 202. A batch has at most 64 references; the background queue holds eight batches. Fetch failures are skipped and logged without URLs.
//!
//! `[media] store_dir` defaults to `<data_dir>/media/store`; samples live below it in `samples`, with a JSON index. `[media.samples]` keys are `blur` (`always`, `ask`, or `off`, default `ask`), `mature_threshold` (default 4), `allowed_hosts` (exact host names), `max_file_bytes` (default 100 MiB, ceiling 512 MiB), `max_cache_bytes` (default 2 GiB, ceiling 20 GiB), and `default_prompt`. Cache limits must accommodate one file. Active entries are fetched once per URL until eviction. Content hashes deduplicate bytes across models and URLs. Reads refresh LRU timestamps. Missing files are removed from the index on restart.
//!
//! `GET /api/v1/media/samples/settings` reads the effective blur and threshold. `PUT` on that route requires manage scope and accepts `{blur, mature_threshold}`; the index persists these overrides across restarts. Listings always retain explicit mature flags and apply the current threshold to stored source levels. The UI applies blur.
//!
//! `POST /api/v1/media/samples/render` accepts `{model_id}` and queues the fixed prompt with seed 0. The current queue supports only the installed Flux.2 Klein 4B recipe with all its parts; other models receive status 422. The index persists pending jobs, copies completed outputs into the cache with origin `own`, and retains their prompts independently of job retention. Cache contents are never executed. Video posters belong to the UI.

use crate::gateway::{AppState, Caller};
use crate::manager::Manager;
use crate::media::{JobState, MediaQueue};
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cogitator_core::config::{SampleBlur, SamplesConfig};
use cogitator_core::keys::Class;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SampleKind {
    Image,
    Video,
    Audio,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SampleReference {
    pub url: String,
    pub kind: SampleKind,
    #[serde(default)]
    pub nsfw: bool,
    #[serde(default, alias = "nsfwLevel")]
    pub nsfw_level: Option<u32>,
    pub prompt: Option<String>,
    pub origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub hash: String,
    pub kind: SampleKind,
    pub nsfw: bool,
    pub prompt: Option<String>,
    pub origin: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    model: String,
    url: String,
    nsfw_level: Option<u32>,
    fetched_at: u64,
    sample: Sample,
}

#[derive(Clone, Serialize, Deserialize)]
struct Blob {
    content_type: String,
    size: u64,
    last_used: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Render {
    model: String,
    job: String,
    caller: String,
    prompt: String,
    nsfw: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Settings {
    pub blur: SampleBlur,
    pub mature_threshold: u32,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    blobs: BTreeMap<String, Blob>,
    records: Vec<Record>,
    #[serde(default)]
    settings: Option<Settings>,
    #[serde(default)]
    renders: Vec<Render>,
}

#[derive(Clone)]
pub struct SampleCache {
    dir: PathBuf,
    config: SamplesConfig,
    index: Arc<Mutex<Index>>,
    client: reqwest::Client,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis().min(u64::MAX as u128) as u64
}

fn allowed(url: &reqwest::Url, hosts: &[String]) -> bool {
    let host = url.host_str().unwrap_or("");
    let local = host == "127.0.0.1" || host == "localhost" || host == "[::1]";
    (url.scheme() == "https" || (url.scheme() == "http" && local))
        && url.username().is_empty()
        && url.password().is_none()
        && hosts.iter().any(|h| host.eq_ignore_ascii_case(h))
}

fn signature(bytes: &[u8], declared: &str) -> Option<(SampleKind, &'static str)> {
    use SampleKind::*;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some((Image, "image/png"))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some((Image, "image/jpeg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some((Image, "image/gif"))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some((Image, "image/webp"))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        Some((Audio, "audio/wav"))
    } else if bytes.starts_with(b"fLaC") {
        Some((Audio, "audio/flac"))
    } else if bytes.starts_with(b"ID3") || (bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] & 0xe6 == 0xe2) {
        Some((Audio, "audio/mpeg"))
    } else if bytes.starts_with(b"OggS") {
        if bytes.windows(6).any(|w| w == b"theora") { Some((Video, "video/ogg")) } else { Some((Audio, "audio/ogg")) }
    } else if bytes.get(4..8) == Some(b"ftyp") {
        match bytes.get(8..12)? {
            b"avif" | b"avis" => Some((Image, "image/avif")),
            b"M4A " | b"M4B " => Some((Audio, "audio/mp4")),
            _ if declared == "audio/mp4" => Some((Audio, "audio/mp4")),
            _ => Some((Video, "video/mp4")),
        }
    } else if bytes.starts_with(b"\x1a\x45\xdf\xa3") && bytes.windows(4).any(|w| w == b"webm") {
        Some(if declared == "audio/webm" { (Audio, "audio/webm") } else { (Video, "video/webm") })
    } else {
        None
    }
}

impl SampleCache {
    pub fn open(dir: PathBuf, config: SamplesConfig) -> anyhow::Result<Self> {
        config.validate()?;
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("index.json");
        let mut index: Index = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Index::default(),
            Err(e) => return Err(e.into()),
        };
        index.blobs.retain(|hash, blob| valid_hash(hash) && std::fs::metadata(dir.join(hash)).is_ok_and(|m| m.is_file() && m.len() == blob.size));
        index.records.retain(|r| index.blobs.contains_key(&r.sample.hash));
        let hosts = config.allowed_hosts.clone();
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= 5 || !allowed(attempt.url(), &hosts) { attempt.stop() } else { attempt.follow() }
            }))
            .build()?;
        let cache = Self { dir, config, index: Arc::new(Mutex::new(Index::default())), client };
        cache.evict(&mut index, 0)?;
        cache.save(&index)?;
        // Unindexed bytes can remain after a crash between renaming a download and saving its index.
        for item in std::fs::read_dir(&cache.dir)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if (valid_hash(&name) && !index.blobs.contains_key(&name)) || name == "incoming.tmp" {
                std::fs::remove_file(item.path())?;
            }
        }
        Ok(Self { index: Arc::new(Mutex::new(index)), ..cache })
    }

    fn save(&self, index: &Index) -> anyhow::Result<()> {
        let tmp = self.dir.join("index.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(index)?)?;
        std::fs::rename(tmp, self.dir.join("index.json"))?;
        Ok(())
    }

    fn effective(&self, index: &Index) -> Settings {
        index.settings.unwrap_or(Settings { blur: self.config.blur, mature_threshold: self.config.mature_threshold })
    }

    fn evict(&self, index: &mut Index, incoming: u64) -> anyhow::Result<()> {
        let mut total: u64 = index.blobs.values().map(|b| b.size).sum();
        while total.saturating_add(incoming) > self.config.max_cache_bytes {
            let hash = index.blobs.iter().min_by_key(|(_, b)| b.last_used).map(|(h, _)| h.clone()).ok_or_else(|| anyhow::anyhow!("cache capacity exceeded"))?;
            let blob = index.blobs.get(&hash).unwrap();
            match std::fs::remove_file(self.dir.join(&hash)) {
                Ok(()) => {},
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
                Err(e) => return Err(e.into()),
            }
            total -= blob.size;
            index.blobs.remove(&hash);
            index.records.retain(|r| r.sample.hash != hash);
        }
        Ok(())
    }

    fn validate_reference(&self, reference: &SampleReference) -> anyhow::Result<()> {
        let url = reqwest::Url::parse(&reference.url)?;
        anyhow::ensure!(allowed(&url, &self.config.allowed_hosts), "sample host or scheme is not allowed");
        anyhow::ensure!(reference.url.len() <= 8192 && reference.origin.len() <= 128 && !reference.origin.trim().is_empty() && reference.origin != "own", "invalid sample origin or URL");
        anyhow::ensure!(reference.prompt.as_ref().is_none_or(|p| p.len() <= 16384), "sample prompt too long");
        Ok(())
    }

    pub async fn fetch(&self, model: &str, reference: SampleReference) -> anyhow::Result<String> {
        self.validate_reference(&reference)?;
        let mut index = self.index.lock().await;
        let existing = index.records.iter().find(|r| r.url == reference.url).cloned();
        let (hash, fetched_at) = if let Some(record) = existing {
            anyhow::ensure!(record.sample.kind == reference.kind, "sample kind mismatch");
            (record.sample.hash, record.fetched_at)
        } else {
            let result = self.download(&mut index, &reference).await;
            if result.is_err() {
                let _ = tokio::fs::remove_file(self.dir.join("incoming.tmp")).await;
                self.save(&index)?;
            }
            (result?, now())
        };
        let nsfw = reference.nsfw || index.records.iter().any(|r| r.sample.hash == hash && r.sample.nsfw);
        let nsfw_level = reference.nsfw_level.into_iter().chain(index.records.iter().filter(|r| r.sample.hash == hash).filter_map(|r| r.nsfw_level)).max();
        index.records.retain(|r| r.model != model || r.url != reference.url);
        index.records.push(Record {
            model: model.into(), url: reference.url, nsfw_level, fetched_at,
            sample: Sample { hash: hash.clone(), kind: reference.kind, nsfw, prompt: reference.prompt, origin: reference.origin },
        });
        index.blobs.get_mut(&hash).unwrap().last_used = now();
        self.save(&index)?;
        Ok(hash)
    }

    async fn download(&self, index: &mut Index, reference: &SampleReference) -> anyhow::Result<String> {
        let response = self.client.get(&reference.url).send().await?;
        anyhow::ensure!(response.status().is_success(), "sample download failed");
        anyhow::ensure!(response.content_length().is_none_or(|n| n <= self.config.max_file_bytes), "sample file size exceeded");
        let declared = response.headers().get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        anyhow::ensure!(declared.is_empty() || declared == "application/octet-stream" || declared.starts_with("image/") || declared.starts_with("video/") || declared.starts_with("audio/"), "sample content type rejected");
        let tmp = self.dir.join("incoming.tmp");
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut stream = response.bytes_stream();
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let mut prefix = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            size = size.saturating_add(chunk.len() as u64);
            anyhow::ensure!(size <= self.config.max_file_bytes, "sample file size exceeded");
            prefix.extend_from_slice(&chunk[..chunk.len().min(4096 - prefix.len())]);
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);
        let (kind, content_type) = signature(&prefix, &declared).ok_or_else(|| anyhow::anyhow!("sample content signature rejected"))?;
        anyhow::ensure!(kind == reference.kind, "sample kind mismatch");
        let hash = hex::encode(hash.finalize());
        self.install(index, &hash, size, content_type)?;
        Ok(hash)
    }

    fn install(&self, index: &mut Index, hash: &str, size: u64, content_type: &str) -> anyhow::Result<()> {
        if !index.blobs.contains_key(hash) {
            self.evict(index, size)?;
            std::fs::rename(self.dir.join("incoming.tmp"), self.dir.join(hash))?;
            index.blobs.insert(hash.into(), Blob { size, content_type: content_type.into(), last_used: now() });
        } else {
            std::fs::remove_file(self.dir.join("incoming.tmp"))?;
        }
        Ok(())
    }

    pub async fn listing(&self, model: &str) -> anyhow::Result<serde_json::Value> {
        let mut index = self.index.lock().await;
        let settings = self.effective(&index);
        let mut samples: Vec<Sample> = Vec::new();
        for record in index.records.iter().filter(|r| r.model == model) {
            let mut sample = record.sample.clone();
            sample.nsfw |= record.nsfw_level.is_some_and(|n| n >= settings.mature_threshold)
                || index.records.iter().any(|r| r.sample.hash == sample.hash && (r.sample.nsfw || r.nsfw_level.is_some_and(|n| n >= settings.mature_threshold)));
            if let Some(previous) = samples.iter_mut().find(|s| s.hash == sample.hash && s.origin == sample.origin && s.prompt == sample.prompt) {
                previous.nsfw |= sample.nsfw;
            } else {
                samples.push(sample);
            }
        }
        for sample in &samples {
            if let Some(blob) = index.blobs.get_mut(&sample.hash) { blob.last_used = now(); }
        }
        self.save(&index)?;
        Ok(json!({"samples": samples, "blur": settings.blur, "mature_threshold": settings.mature_threshold}))
    }

    async fn serve(&self, hash: &str, headers: &HeaderMap) -> Response {
        if !valid_hash(hash) { return failure(StatusCode::NOT_FOUND, "That sample was not found."); }
        let mut index = self.index.lock().await;
        let Some(blob) = index.blobs.get_mut(hash) else { return failure(StatusCode::NOT_FOUND, "That sample was not found.") };
        let size = blob.size;
        let content_type = blob.content_type.clone();
        let selection = match headers.get(header::RANGE) {
            Some(value) => match value.to_str().ok().and_then(|v| byte_range(v, size)) {
                Some(range) => Some(range),
                None => return (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{size}"))]).into_response(),
            },
            None => None,
        };
        let Ok(mut file) = tokio::fs::File::open(self.dir.join(hash)).await else { return failure(StatusCode::NOT_FOUND, "That sample was not found.") };
        blob.last_used = now();
        if self.save(&index).is_err() { return failure(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the sample index."); }
        drop(index);
        let (start, end) = selection.unwrap_or((0, size - 1));
        if file.seek(std::io::SeekFrom::Start(start)).await.is_err() { return failure(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the sample."); }
        let length = end - start + 1;
        let stream = futures_util::stream::try_unfold((file.take(length), vec![0u8; 65536]), |(mut file, mut buffer)| async move {
            let read = file.read(&mut buffer).await?;
            Ok::<_, std::io::Error>(if read == 0 { None } else { Some((bytes::Bytes::copy_from_slice(&buffer[..read]), (file, buffer))) })
        });
        let mut response = Response::builder()
            .status(if selection.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_LENGTH, length)
            .header(header::ACCEPT_RANGES, "bytes")
            .header("x-content-type-options", "nosniff");
        if selection.is_some() { response = response.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}")); }
        response.body(Body::from_stream(stream)).unwrap()
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    if size == 0 { return None; }
    if start.is_empty() {
        let suffix = end.parse::<u64>().ok()?;
        return (suffix > 0).then_some((size.saturating_sub(suffix), size - 1));
    }
    let start = start.parse::<u64>().ok()?;
    let end = if end.is_empty() { size - 1 } else { end.parse::<u64>().ok()?.min(size - 1) };
    (start <= end && start < size).then_some((start, end))
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": {"message": message, "type": "cogitator_error", "code": "sample_error"}}))).into_response()
}

#[derive(Deserialize)]
struct FetchRequest {
    model_id: String,
    references: Vec<SampleReference>,
}

#[derive(Clone)]
pub struct SampleService {
    cache: Option<SampleCache>,
    queue: Option<MediaQueue>,
    sender: mpsc::Sender<FetchRequest>,
}

impl SampleService {
    pub fn open(manager: &Manager, queue: Option<MediaQueue>) -> Self {
        let media = manager.media_config();
        let config = media.map(|m| m.samples.clone()).unwrap_or_default();
        let store = media.and_then(|m| m.store_dir.clone()).unwrap_or_else(|| manager.data_dir().join("media").join("store"));
        let cache = match SampleCache::open(store.join("samples"), config) {
            Ok(cache) => Some(cache),
            Err(_) => { tracing::error!("sample cache could not be opened"); None },
        };
        let (sender, mut receiver) = mpsc::channel::<FetchRequest>(8);
        let service = Self { cache, queue, sender };
        if let Some(cache) = service.cache.clone() {
            let queue = service.queue.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        batch = receiver.recv() => {
                            let Some(batch) = batch else { break };
                            for reference in batch.references {
                                if cache.fetch(&batch.model_id, reference).await.is_err() { tracing::warn!("sample fetch failed"); }
                            }
                        }
                        _ = tick.tick() => {
                            if let Some(queue) = &queue && cache.collect_renders(queue).await.is_err() {
                                tracing::warn!("own sample could not be cached");
                            }
                        }
                    }
                }
            });
        }
        service
    }
}

pub fn infer_routes(service: SampleService) -> Router<AppState> {
    Router::new()
        .route("/api/v1/media/sample/{hash}", get(cached_file))
        .route("/api/v1/media/samples", get(list))
        .route("/api/v1/media/samples/fetch", post(fetch))
        .route("/api/v1/media/samples/render", post(render))
        .with_state(service)
}

pub fn manage_routes(service: SampleService) -> Router<AppState> {
    Router::new().route("/api/v1/media/samples/settings", get(settings).put(update_settings)).with_state(service)
}

async fn cached_file(State(service): State<SampleService>, Path(hash): Path<String>, headers: HeaderMap) -> Response {
    let Some(cache) = service.cache else { return failure(StatusCode::SERVICE_UNAVAILABLE, "The sample cache is not available.") };
    cache.serve(&hash, &headers).await
}

async fn list(State(service): State<SampleService>, Query(query): Query<BTreeMap<String, String>>) -> Response {
    let Some(cache) = service.cache else { return failure(StatusCode::SERVICE_UNAVAILABLE, "The sample cache is not available.") };
    let Some(model) = query.get("model").filter(|m| !m.is_empty()) else { return failure(StatusCode::BAD_REQUEST, "The model query parameter is missing. Add it and send the request again.") };
    match cache.listing(model).await {
        Ok(value) => Json(value).into_response(),
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the sample index."),
    }
}

async fn fetch(State(service): State<SampleService>, Json(batch): Json<FetchRequest>) -> Response {
    let Some(cache) = &service.cache else { return failure(StatusCode::SERVICE_UNAVAILABLE, "The sample cache is not available.") };
    if batch.model_id.trim().is_empty() || batch.model_id.len() > 1024 || batch.references.len() > 64 || batch.references.iter().any(|r| cache.validate_reference(r).is_err()) {
        return failure(StatusCode::BAD_REQUEST, "The model or sample reference is invalid.");
    }
    let queued = batch.references.len();
    match service.sender.try_send(batch) {
        Ok(()) => (StatusCode::ACCEPTED, Json(json!({"queued": queued}))).into_response(),
        Err(_) => failure(StatusCode::TOO_MANY_REQUESTS, "The sample download queue is full. Try again in a moment."),
    }
}

async fn settings(State(service): State<SampleService>) -> Response {
    let Some(cache) = service.cache else { return failure(StatusCode::SERVICE_UNAVAILABLE, "The sample cache is not available.") };
    let index = cache.index.lock().await;
    Json(cache.effective(&index)).into_response()
}

async fn update_settings(State(service): State<SampleService>, Json(settings): Json<Settings>) -> Response {
    if settings.mature_threshold == 0 || settings.mature_threshold > 32 { return failure(StatusCode::BAD_REQUEST, "mature_threshold must be a number from 1 to 32."); }
    let Some(cache) = service.cache else { return failure(StatusCode::SERVICE_UNAVAILABLE, "The sample cache is not available.") };
    let mut index = cache.index.lock().await;
    let previous = index.settings;
    index.settings = Some(settings);
    if cache.save(&index).is_err() {
        index.settings = previous;
        return failure(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the sample settings.");
    }
    Json(settings).into_response()
}

#[derive(Deserialize)]
struct RenderRequest { model_id: String }

async fn render(State(service): State<SampleService>, Extension(Caller(caller)): Extension<Caller>, Json(request): Json<RenderRequest>) -> Response {
    let (Some(cache), Some(queue)) = (service.cache, service.queue) else { return failure(StatusCode::NOT_FOUND, "Media generation is not available.") };
    let models = tokio::task::spawn_blocking({ let queue = queue.clone(); move || queue.models() }).await.unwrap_or_default();
    let Some(model) = models.iter().find(|m| m.id == request.model_id) else { return failure(StatusCode::NOT_FOUND, "That model is not installed.") };
    if model.file != crate::recipes::CREATE_MODELS[0].file || !crate::recipes::CREATE_MODELS.iter().all(|required| models.iter().any(|m| m.file == required.file)) {
        return failure(StatusCode::UNPROCESSABLE_ENTITY, "Rendering a sample needs the Flux.2 Klein 4B recipe installed with all of its parts. Install any missing parts and try again.");
    }
    let prompt = cache.config.default_prompt.clone();
    let mut index = cache.index.lock().await;
    if let Some(pending) = index.renders.iter().find(|r| r.model == model.id) {
        return (StatusCode::ACCEPTED, Json(json!({"job_id": pending.job}))).into_response();
    }
    let job = match queue.submit(&caller, Class::Low, &json!({"task": "create", "prompt": prompt, "seed": 0})) {
        Ok(job) => job,
        Err(_) => return failure(StatusCode::UNPROCESSABLE_ENTITY, "The sample render request was rejected."),
    };
    index.renders.push(Render { model: model.id.clone(), job: job.id.clone(), caller: caller.clone(), prompt, nsfw: model.nsfw });
    if cache.save(&index).is_err() {
        index.renders.retain(|r| r.job != job.id);
        queue.cancel(&caller, &job.id);
        return failure(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the sample render.");
    }
    (StatusCode::ACCEPTED, Json(json!({"job_id": job.id}))).into_response()
}

impl SampleCache {
    async fn collect_renders(&self, queue: &MediaQueue) -> anyhow::Result<()> {
        let mut index = self.index.lock().await;
        for render in index.renders.clone() {
            let job = queue.view(&render.caller, &render.job);
            if job.as_ref().is_some_and(|j| !j.state.finished()) { continue; }
            if let Some(job) = job.filter(|j| j.state == JobState::Done) {
                for output in job.files {
                    let (bytes, declared) = queue.file(&render.caller, &render.job, output.index).ok_or_else(|| anyhow::anyhow!("sample output missing"))?;
                    anyhow::ensure!(bytes.len() as u64 <= self.config.max_file_bytes, "sample file size exceeded");
                    let (kind, content_type) = signature(&bytes, &declared).ok_or_else(|| anyhow::anyhow!("sample content signature rejected"))?;
                    let hash = hex::encode(Sha256::digest(&bytes));
                    std::fs::write(self.dir.join("incoming.tmp"), &bytes)?;
                    self.install(&mut index, &hash, bytes.len() as u64, content_type)?;
                    index.records.retain(|r| r.model != render.model || r.sample.origin != "own");
                    index.records.push(Record {
                        model: render.model.clone(), url: format!("own:{}", render.job), nsfw_level: None, fetched_at: now(),
                        sample: Sample { hash, kind, nsfw: render.nsfw, prompt: Some(render.prompt.clone()), origin: "own".into() },
                    });
                }
            }
            index.renders.retain(|r| r.job != render.job);
            self.save(&index)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsample";
    const MP4: &[u8] = b"\x00\x00\x00\x18ftypisom00000000";
    const WAV: &[u8] = b"RIFF0000WAVEfmt 00000000";

    struct Server {
        base: String,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Server {
        fn drop(&mut self) { self.task.abort(); }
    }

    async fn server(router: Router) -> Server {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Server { base, task }
    }

    fn config() -> SamplesConfig {
        SamplesConfig { allowed_hosts: vec!["127.0.0.1".into()], max_file_bytes: 64, max_cache_bytes: 128, ..Default::default() }
    }

    fn reference(base: &str, path: &str, kind: SampleKind) -> SampleReference {
        SampleReference { url: format!("{base}/{path}"), kind, nsfw: false, nsfw_level: None, prompt: Some("a teapot".into()), origin: "civitai".into() }
    }

    #[tokio::test]
    async fn repeated_urls_are_fetched_once_and_content_deduplicates_across_models_and_restarts() {
        let hits = Arc::new(AtomicUsize::new(0));
        let source = server(Router::new().route("/{name}", get({
            let hits = hits.clone();
            move || { let hits = hits.clone(); async move { hits.fetch_add(1, Ordering::SeqCst); ([(header::CONTENT_TYPE, "image/png")], PNG) } }
        }))).await;
        let dir = tempfile::tempdir().unwrap();
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        let first = cache.fetch("first", reference(&source.base, "one", SampleKind::Image)).await.unwrap();
        let second = cache.fetch("second", reference(&source.base, "one", SampleKind::Image)).await.unwrap();
        let third = cache.fetch("third", reference(&source.base, "two", SampleKind::Image)).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(first, third);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let index = cache.index.lock().await;
        assert_eq!(index.blobs.len(), 1);
        assert_eq!(index.records.len(), 3);
        assert_eq!(index.blobs[&first].size, PNG.len() as u64);
        assert!(index.records[0].fetched_at > 0);
        drop(index);
        drop(cache);
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        assert_eq!(cache.fetch("first", reference(&source.base, "one", SampleKind::Image)).await.unwrap(), first);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(cache.listing("second").await.unwrap()["samples"][0]["hash"], first);
    }

    #[tokio::test]
    async fn hosts_schemes_credentials_and_redirects_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        for url in ["https://huggingface.co/file", "https://127.0.0.1.attacker.example/file", "file:///etc/passwd", "ftp://127.0.0.1/file", "http://user:secret@127.0.0.1/file"] {
            let mut sample = reference("", "", SampleKind::Image);
            sample.url = url.into();
            assert!(cache.fetch("m", sample).await.is_err());
        }
        let source = server(Router::new()
            .route("/blocked", get(|| async { (StatusCode::FOUND, [(header::LOCATION, "http://localhost:1/file")]) }))
            .route("/loop", get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/loop")]) }))
            .route("/allowed", get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/image")]) }))
            .route("/image", get(|| async { PNG }))).await;
        assert!(cache.fetch("m", reference(&source.base, "blocked", SampleKind::Image)).await.is_err());
        assert!(cache.fetch("m", reference(&source.base, "loop", SampleKind::Image)).await.is_err());
        assert!(cache.fetch("m", reference(&source.base, "allowed", SampleKind::Image)).await.is_ok());
        let defaults = SamplesConfig::default();
        assert!(allowed(&reqwest::Url::parse("https://image.civitai.com/file").unwrap(), &defaults.allowed_hosts));
        assert!(!allowed(&reqwest::Url::parse("https://image.civitai.com.attacker.example/file").unwrap(), &defaults.allowed_hosts));
        assert!(!allowed(&reqwest::Url::parse("http://image.civitai.com/file").unwrap(), &defaults.allowed_hosts));
    }

    #[tokio::test]
    async fn declared_and_streamed_size_caps_reject_files_and_remove_staging_bytes() {
        let source = server(Router::new()
            .route("/length", get(|| async { ([(header::CONTENT_TYPE, "image/png")], vec![0u8; 65]) }))
            .route("/stream", get(|| async {
                let chunks = [Ok::<_, std::io::Error>(bytes::Bytes::from_static(PNG)), Ok(bytes::Bytes::from(vec![0; 65]))];
                Body::from_stream(futures_util::stream::iter(chunks))
            }))).await;
        let dir = tempfile::tempdir().unwrap();
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        for path in ["length", "stream"] {
            assert!(cache.fetch("m", reference(&source.base, path, SampleKind::Image)).await.unwrap_err().to_string().contains("size exceeded"));
            assert!(!dir.path().join("incoming.tmp").exists());
            assert!(cache.index.lock().await.blobs.is_empty());
        }
    }

    #[tokio::test]
    async fn content_signatures_reject_html_svg_executables_and_kind_mismatches() {
        let source = server(Router::new()
            .route("/html", get(|| async { ([(header::CONTENT_TYPE, "image/png")], b"<html>no</html>".as_slice()) }))
            .route("/svg", get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], b"<svg></svg>".as_slice()) }))
            .route("/exe", get(|| async { ([(header::CONTENT_TYPE, "application/octet-stream")], b"MZexecutable".as_slice()) }))
            .route("/declared", get(|| async { ([(header::CONTENT_TYPE, "text/html")], PNG) }))
            .route("/mismatch", get(|| async { PNG }))).await;
        let dir = tempfile::tempdir().unwrap();
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        for path in ["html", "svg", "exe", "declared"] {
            assert!(cache.fetch("m", reference(&source.base, path, SampleKind::Image)).await.is_err(), "{path}");
        }
        assert!(cache.fetch("m", reference(&source.base, "mismatch", SampleKind::Audio)).await.is_err());
        assert!(cache.index.lock().await.blobs.is_empty());
    }

    #[tokio::test]
    async fn eviction_removes_the_least_recently_read_blob_and_every_model_association() {
        let source = server(Router::new().route("/{name}", get(|Path(name): Path<String>| async move {
            let mut bytes = PNG.to_vec();
            bytes.extend_from_slice(name.as_bytes());
            bytes
        }))).await;
        let dir = tempfile::tempdir().unwrap();
        let bytes = (PNG.len() + 1) as u64;
        let config = SamplesConfig { max_file_bytes: bytes, max_cache_bytes: bytes * 2, ..config() };
        let cache = SampleCache::open(dir.path().into(), config.clone()).unwrap();
        let first = cache.fetch("first", reference(&source.base, "a", SampleKind::Image)).await.unwrap();
        let second = cache.fetch("second", reference(&source.base, "b", SampleKind::Image)).await.unwrap();
        cache.fetch("second-copy", reference(&source.base, "b", SampleKind::Image)).await.unwrap();
        {
            let mut index = cache.index.lock().await;
            index.blobs.get_mut(&first).unwrap().last_used = 1;
            index.blobs.get_mut(&second).unwrap().last_used = 2;
        }
        cache.serve(&first, &HeaderMap::new()).await;
        cache.fetch("third", reference(&source.base, "c", SampleKind::Image)).await.unwrap();
        assert!(dir.path().join(&first).exists());
        assert!(!dir.path().join(&second).exists());
        assert_eq!(cache.listing("second").await.unwrap()["samples"], json!([]));
        assert_eq!(cache.listing("second-copy").await.unwrap()["samples"], json!([]));
        assert_eq!(cache.index.lock().await.blobs.values().map(|b| b.size).sum::<u64>(), bytes * 2);
        drop(cache);
        let cache = SampleCache::open(dir.path().into(), SamplesConfig { max_cache_bytes: bytes, ..config }).unwrap();
        assert_eq!(cache.index.lock().await.blobs.len(), 1);
    }

    #[tokio::test]
    async fn images_video_and_audio_serve_full_open_suffix_and_unsatisfiable_ranges() {
        let source = server(Router::new()
            .route("/image", get(|| async { PNG }))
            .route("/video", get(|| async { MP4 }))
            .route("/audio", get(|| async { WAV }))).await;
        let dir = tempfile::tempdir().unwrap();
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        for (path, kind, bytes, content_type) in [("image", SampleKind::Image, PNG, "image/png"), ("video", SampleKind::Video, MP4, "video/mp4"), ("audio", SampleKind::Audio, WAV, "audio/wav")] {
            let hash = cache.fetch("m", reference(&source.base, path, kind)).await.unwrap();
            let full = cache.serve(&hash, &HeaderMap::new()).await;
            assert_eq!(full.status(), 200);
            assert_eq!(full.headers()[header::CONTENT_TYPE], content_type);
            assert_eq!(full.headers()[header::ACCEPT_RANGES], "bytes");
            assert_eq!(axum::body::to_bytes(full.into_body(), 128).await.unwrap().as_ref(), bytes);
            for (range, start, end) in [("bytes=1-3", 1, 3), ("bytes=2-", 2, bytes.len() - 1), ("bytes=-4", bytes.len() - 4, bytes.len() - 1), ("bytes=1-999", 1, bytes.len() - 1)] {
                let mut headers = HeaderMap::new();
                headers.insert(header::RANGE, range.parse().unwrap());
                let response = cache.serve(&hash, &headers).await;
                assert_eq!(response.status(), 206);
                assert_eq!(response.headers()[header::CONTENT_RANGE], format!("bytes {start}-{end}/{}", bytes.len()));
                assert_eq!(axum::body::to_bytes(response.into_body(), 128).await.unwrap().as_ref(), &bytes[start..=end]);
            }
            for range in ["bytes=999-", "bytes=3-1", "bytes=-0", "bytes=0-1,3-4", "items=1-3", "bytes=abc-"] {
                let mut headers = HeaderMap::new();
                headers.insert(header::RANGE, range.parse().unwrap());
                let response = cache.serve(&hash, &headers).await;
                assert_eq!(response.status(), 416);
                assert_eq!(response.headers()[header::CONTENT_RANGE], format!("bytes */{}", bytes.len()));
            }
        }
        assert_eq!(cache.serve("../index.json", &HeaderMap::new()).await.status(), 404);
        assert_eq!(cache.serve(&"a".repeat(64), &HeaderMap::new()).await.status(), 404);
    }

    #[tokio::test]
    async fn listing_keeps_mature_flags_across_deduplication_settings_and_refetches() {
        let source = server(Router::new().route("/{name}", get(|| async { PNG }))).await;
        let dir = tempfile::tempdir().unwrap();
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        let mut mature = reference(&source.base, "mature", SampleKind::Image);
        mature.nsfw_level = Some(8);
        let hash = cache.fetch("m", mature).await.unwrap();
        cache.fetch("other", reference(&source.base, "same", SampleKind::Image)).await.unwrap();
        cache.fetch("m", reference(&source.base, "mature", SampleKind::Image)).await.unwrap();
        let listing = cache.listing("m").await.unwrap();
        assert_eq!(listing, json!({"samples": [{"hash": hash, "kind": "image", "nsfw": true, "prompt": "a teapot", "origin": "civitai"}], "blur": "ask", "mature_threshold": 4}));
        assert_eq!(cache.listing("other").await.unwrap()["samples"][0]["nsfw"], true);
        assert_eq!(cache.listing("absent").await.unwrap()["samples"], json!([]));
        let (sender, _receiver) = mpsc::channel(1);
        let service = SampleService { cache: Some(cache.clone()), queue: None, sender };
        assert_eq!(update_settings(State(service.clone()), Json(Settings { blur: SampleBlur::Off, mature_threshold: 16 })).await.status(), 200);
        assert_eq!(cache.listing("m").await.unwrap()["samples"][0]["nsfw"], false);
        assert_eq!(update_settings(State(service), Json(Settings { blur: SampleBlur::Always, mature_threshold: 0 })).await.status(), 400);
        drop(cache);
        let cache = SampleCache::open(dir.path().into(), config()).unwrap();
        assert_eq!(cache.listing("m").await.unwrap()["blur"], "off");
        let mut explicit = reference(&source.base, "explicit", SampleKind::Image);
        explicit.nsfw = true;
        cache.fetch("explicit", explicit).await.unwrap();
        assert_eq!(cache.listing("m").await.unwrap()["samples"][0]["nsfw"], true);
    }

    #[test]
    fn cache_settings_reject_values_above_ceilings_and_invalid_defaults() {
        for config in [
            SamplesConfig { max_file_bytes: 0, ..Default::default() },
            SamplesConfig { max_file_bytes: 512 * 1024 * 1024 + 1, ..Default::default() },
            SamplesConfig { max_cache_bytes: 20 * 1024 * 1024 * 1024 + 1, ..Default::default() },
            SamplesConfig { max_cache_bytes: 1, ..Default::default() },
            SamplesConfig { mature_threshold: 0, ..Default::default() },
            SamplesConfig { default_prompt: " ".into(), ..Default::default() },
        ] { assert!(config.validate().is_err()); }
    }

    #[tokio::test]
    async fn gateway_auth_background_fetch_settings_and_listing_use_the_configured_store() {
        use cogitator_core::config::Config;
        use cogitator_core::keys::{KeyStore, Scope};
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let source = server(Router::new().route("/image", get({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move { started.notify_one(); release.notified().await; ([(header::CONTENT_TYPE, "image/png")], PNG) }
            }
        }))).await;
        let dir = tempfile::tempdir().unwrap();
        let cfg: Config = serde_json::from_value(json!({
            "data_dir": dir.path(),
            "media": {"comfyui_dir": dir.path().join("unused"), "store_dir": dir.path().join("custom-store"), "samples": config()},
        })).unwrap();
        let key_path = dir.path().join("keys.json");
        let mut keys = KeyStore::open(&key_path).unwrap();
        let infer = keys.create("reader", Scope::Infer).unwrap();
        let manage = keys.create("owner", Scope::Manage).unwrap();
        let manager = Manager::new(&cfg);
        let gateway = server(crate::gateway::router(crate::gateway::app_state(manager, key_path).unwrap())).await;
        let client = reqwest::Client::new();
        let listing_url = format!("{}/api/v1/media/samples?model=m", gateway.base);
        assert_eq!(client.get(&listing_url).send().await.unwrap().status(), 401);
        let accepted = client.post(format!("{}/api/v1/media/samples/fetch", gateway.base)).bearer_auth(&infer)
            .json(&json!({"model_id": "m", "references": [{"url": format!("{}/image", source.base), "kind": "image", "nsfwLevel": 8, "origin": "civitai", "prompt": "a teapot"}]}));
        let response = tokio::time::timeout(Duration::from_secs(2), accepted.send()).await.unwrap().unwrap();
        assert_eq!(response.status(), 202);
        assert_eq!(response.json::<serde_json::Value>().await.unwrap(), json!({"queued": 1}));
        tokio::time::timeout(Duration::from_secs(2), started.notified()).await.unwrap();
        release.notify_one();
        let listing = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let value = client.get(&listing_url).bearer_auth(&infer).send().await.unwrap().json::<serde_json::Value>().await.unwrap();
                if value["samples"].as_array().is_some_and(|s| s.len() == 1) { break value; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert_eq!(listing["samples"][0]["nsfw"], true);
        let hash = listing["samples"][0]["hash"].as_str().unwrap();
        assert!(dir.path().join("custom-store/samples").join(hash).is_file());
        let file_url = format!("{}/api/v1/media/sample/{hash}", gateway.base);
        assert_eq!(client.get(&file_url).send().await.unwrap().status(), 401);
        let file = client.get(&file_url).bearer_auth(&infer).header(header::RANGE, "bytes=0-3").send().await.unwrap();
        assert_eq!(file.status(), 206);
        assert_eq!(file.bytes().await.unwrap().as_ref(), &PNG[..4]);
        let settings_url = format!("{}/api/v1/media/samples/settings", gateway.base);
        let settings = json!({"blur": "off", "mature_threshold": 16});
        assert_eq!(client.put(&settings_url).bearer_auth(&infer).json(&settings).send().await.unwrap().status(), 403);
        assert_eq!(client.put(&settings_url).bearer_auth(&manage).json(&settings).send().await.unwrap().status(), 200);
        assert_eq!(client.get(&settings_url).bearer_auth(&manage).send().await.unwrap().json::<serde_json::Value>().await.unwrap(), settings);
        assert_eq!(client.get(&listing_url).bearer_auth(&infer).send().await.unwrap().json::<serde_json::Value>().await.unwrap()["blur"], "off");
        assert_eq!(client.post(format!("{}/api/v1/media/samples/fetch", gateway.base)).bearer_auth(&infer)
            .json(&json!({"model_id": "m", "references": [{"url": "https://denied.invalid/file", "kind": "image", "origin": "civitai"}]})).send().await.unwrap().status(), 400);
    }
}
