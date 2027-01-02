//! The media job queue: accepts a request, holds it until the machine can run it, runs it on the engine the manager
//! supervises for the model it names (a stable-diffusion.cpp server, or ComfyUI), keeps the result, and records where it
//! came from.
//!
//! Either engine runs one job at a time, so one worker drains the queue. A job is `queued` until the engine is up, `held` while the
//! manager says it must wait (a low-class job that would evict a language model, a closed gate, no room), `running`, and then
//! `done`, `failed` or `cancelled`. Held is not an error: the job retries by itself and says why it waits.

use crate::comfy::{ComfyClient, ComfyError, OutputFile};
use crate::gate::MediaPlan;
use crate::manager::{LoadError, Manager, Unload};
use crate::modelstore::{self, ModelEntry};
use crate::recipes::{self, CREATE_MODELS, CREATE_RECIPE, CREATE_VERSION, CreateParams};
use crate::sdcpp::{self, SdClient, SdError};
use base64::Engine as _;
use cogitator_core::config::{MEDIA_ENGINE_ID, MediaConfig, MediaMode, SdConfig, SdKind, SdModel};
use cogitator_core::keys::Class;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long one job may run before it is stopped.
const JOB_DEADLINE: Duration = Duration::from_secs(30 * 60);
const MAX_SHARED_JOBS: usize = 8;
const MAX_SHARED_RESULT: u64 = 64 * 1024 * 1024;
/// The wait before a held job asks again, by how many times it has been held: 5 s, then 10, 20, 40 and 60.
fn hold_backoff(attempts: u32) -> Duration {
    Duration::from_secs((5u64 << attempts.saturating_sub(1).min(4)).min(60))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Held,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn finished(self) -> bool {
        matches!(self, JobState::Done | JobState::Failed | JobState::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredFile {
    name: String,
    bytes: u64,
    content_type: String,
    #[serde(skip)]
    content: Option<bytes::Bytes>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Job {
    id: String,
    #[serde(default)]
    ledger_id: Option<String>,
    caller: String,
    class: Class,
    seq: u64,
    task: String,
    params: CreateParams,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_count: Option<usize>,
    state: JobState,
    held: Option<String>,
    error: Option<String>,
    created: u64,
    updated: u64,
    files: Vec<StoredFile>,
    provenance: Option<Value>,
    #[serde(default)]
    attempts: u32,
    #[serde(skip)]
    cancel: Arc<AtomicBool>,
    #[serde(skip, default = "Instant::now")]
    retry_at: Instant,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    shared: bool,
    #[serde(skip)]
    on_served: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Job {
    fn shared(&self) -> bool {
        self.shared
    }
}

/// What a client sees of a job.
#[derive(Debug, Clone, Serialize)]
pub struct JobView {
    pub id: String,
    pub task: String,
    pub inputs: usize,
    pub state: JobState,
    /// Why the job is waiting, while it is `held`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created: u64,
    pub updated: u64,
    pub files: Vec<FileView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileView {
    pub index: usize,
    pub name: String,
    pub bytes: u64,
    pub content_type: String,
    pub url: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SubmitError {
    #[error("{0}")]
    Invalid(String),
}

#[derive(Clone)]
pub struct MediaQueue {
    inner: Arc<Inner>,
}

struct Inner {
    manager: Arc<Manager>,
    media: Option<MediaConfig>,
    sd: Option<SdConfig>,
    /// The mode the running ComfyUI was started in; meaningful only while it is loaded.
    mode: Mutex<Option<MediaMode>>,
    dir: PathBuf,
    comfy_output: PathBuf,
    model_dirs: Vec<PathBuf>,
    keep: Duration,
    jobs: Mutex<HashMap<String, Job>>,
    seq: AtomicU64,
    wake: tokio::sync::Notify,
    worker_started: AtomicBool,
    hashing: Mutex<HashSet<PathBuf>>,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn new_id() -> String {
    let mut raw = [0u8; 6];
    getrandom::fill(&mut raw).expect("the system random source");
    format!("mj_{}", hex::encode(raw))
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

/// What makes a job: a stable-diffusion.cpp model, or the ComfyUI recipe.
#[derive(Clone)]
enum Backend {
    Comfy,
    Sd(SdModel),
}

impl Backend {
    fn engine_id(&self) -> String {
        match self {
            Backend::Comfy => MEDIA_ENGINE_ID.to_string(),
            Backend::Sd(model) => model.engine_id(),
        }
    }
}

/// RAM that must stay available beyond a model's own `memory_mb` before its server is started cold.
const SD_RAM_FLOOR_MB: u64 = 4096;
/// The picture size a video model makes when a job names none.
const VIDEO_SIZE: (u32, u32) = (832, 480);
const MAX_INPUT_BYTES: usize = 12 * 1024 * 1024;

fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let size = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(8..16)? == b"\0\0\0\rIHDR" {
        (u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?), u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?))
    } else if bytes.starts_with(b"\xff\xd8") {
        let mut at = 2;
        loop {
            if *bytes.get(at)? != 0xff { return None; }
            while *bytes.get(at)? == 0xff { at += 1; }
            let marker = *bytes.get(at)?;
            at += 1;
            if matches!(marker, 0xd9 | 0xda | 0x00) { return None; }
            if matches!(marker, 0x01 | 0xd0..=0xd8) { continue; }
            let len = u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize;
            if len < 2 { return None; }
            let segment = bytes.get(at..at + len)?;
            if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                if len < 8 { return None; }
                break (u16::from_be_bytes(segment[5..7].try_into().ok()?) as u32, u16::from_be_bytes(segment[3..5].try_into().ok()?) as u32);
            }
            at += len;
        }
    } else {
        return None;
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

fn comfy_models(params: &CreateParams) -> &'static [recipes::ModelRef] {
    if params.model.as_deref() == Some(recipes::WAN_VACE) { &recipes::WAN_MODELS } else { &CREATE_MODELS }
}

fn task_params(request: &Value) -> Result<(&str, CreateParams, Vec<String>), String> {
    let task = request["task"].as_str().unwrap_or("create");
    if task == "video_to_video" {
        if request.get("model").is_some_and(|model| !model.is_null() && model.as_str() != Some(recipes::WAN_VACE)) {
            return Err("video_to_video requires the wan-vace-1.3b model".into());
        }
        let encoded = request["video"].as_str().ok_or("video must be a base64 MP4")?;
        if encoded.len() > MAX_INPUT_BYTES.div_ceil(3) * 4 {
            return Err("video is too large".into());
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| "video must be a base64 MP4")?;
        if bytes.len() > MAX_INPUT_BYTES || bytes.get(4..8) != Some(b"ftyp") {
            return Err("video must be a base64 MP4".into());
        }
        let mut req = request.clone();
        req["model"] = json!(recipes::WAN_VACE);
        req["width"] = json!(832);
        req["height"] = json!(480);
        req["frames"] = json!(25);
        req["fps"] = json!(24);
        req["steps"] = json!(20);
        return Ok((task, CreateParams::from_request(&req)?, vec![encoded.to_owned()]));
    }
    if !matches!(task, "create" | "edit") {
        return Err(format!("unknown task {task:?}; this build offers: create, edit, video_to_video"));
    }
    let mut images = Vec::new();
    let mut size = (1024, 1024);
    if task == "create" {
        if request.get("images").is_some() { return Err("create jobs do not accept images".into()); }
    } else {
        let inputs = request["images"].as_array().filter(|v| !v.is_empty()).ok_or("an edit job needs 1 to 4 images")?;
        if inputs.len() > 4 { return Err("an edit job needs 1 to 4 images".into()); }
        for (i, input) in inputs.iter().enumerate() {
            let invalid = || format!("images[{i}] must be valid base64 or a base64 data URL");
            let text = input.as_str().ok_or_else(invalid)?;
            let text = if text.starts_with("data:") {
                let (_, data) = text.split_once(',').filter(|(h, _)| h.ends_with(";base64")).ok_or_else(invalid)?;
                data
            } else { text };
            if text.len() > MAX_INPUT_BYTES.div_ceil(3) * 4 { return Err(format!("images[{i}] must be at most 12 MB decoded")); }
            let bytes = base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| invalid())?;
            if bytes.len() > MAX_INPUT_BYTES { return Err(format!("images[{i}] must be at most 12 MB decoded")); }
            if i == 0 { size = image_size(&bytes).unwrap_or(size); }
            images.push(text.to_string());
        }
    }
    let mut params = CreateParams::from_request(request).map_err(|e| if task == "edit" && e == "a create job needs a prompt" { "an edit job needs a prompt".into() } else { e })?;
    if task == "edit" {
        for (key, value, target) in [("width", size.0, &mut params.width), ("height", size.1, &mut params.height)] {
            if matches!(request.get(key), None | Some(Value::Null)) {
                *target = (value.saturating_add(8) / 16 * 16).clamp(256, 2048);
            }
        }
    }
    Ok((task, params, images))
}

#[cfg(test)]
#[test]
fn wan_request_uses_a_bounded_motion_recipe() {
    let request = json!({"task":"video_to_video","prompt":"test","video":"AAAAGGZ0eXBpc29t","width":2048,"frames":241});
    let (task, params, inputs) = task_params(&request).unwrap();
    assert_eq!(task, "video_to_video");
    assert_eq!(params.model.as_deref(), Some(recipes::WAN_VACE));
    assert_eq!((params.width, params.height, params.frames), (832, 480, Some(25)));
    assert_eq!(inputs, ["AAAAGGZ0eXBpc29t"]);
    let graph = recipes::wan_graph(&params, "input.mp4", "probe");
    assert_eq!(graph["vace"]["inputs"]["control_video"], json!(["edges", 0]));
    assert_eq!(graph["load"]["inputs"]["file"], "input.mp4");
    assert!(task_params(&json!({"task":"video_to_video","prompt":"test","video":"aGk="})).is_err());
}

/// Fills what a job left open from the model's own settings: its steps, and for a video model the size, frame count and rate.
fn apply_sd_defaults(params: &mut CreateParams, model: &SdModel, request: &Value) {
    let given = |key: &str| !matches!(request.get(key), None | Some(Value::Null));
    params.model = Some(model.name.clone());
    if !given("steps") {
        if let Some(steps) = model.steps {
            params.steps = steps;
        } else if model.kind == SdKind::Video {
            params.steps = 30;
        }
    }
    if model.kind == SdKind::Video {
        if !given("width") {
            params.width = VIDEO_SIZE.0;
        }
        if !given("height") {
            params.height = VIDEO_SIZE.1;
        }
        params.frames.get_or_insert(model.frames.unwrap_or(33));
        params.fps.get_or_insert(model.fps.unwrap_or(16));
    }
}

/// The model files named in an `sd-server` argument list, by the flag that loads them.
fn sd_model_files(model: &SdModel) -> Vec<(String, PathBuf)> {
    const FLAGS: [&str; 12] = ["-m", "--model", "--diffusion-model", "--high-noise-diffusion-model", "--llm", "--vae", "--clip_l", "--clip_g", "--t5xxl", "--clip_vision", "--tokenizer", "--taesd"];
    model
        .args
        .windows(2)
        .filter(|w| FLAGS.contains(&w[0].as_str()))
        .map(|w| (w[0].trim_start_matches('-').to_string(), PathBuf::from(&w[1])))
        .filter(|(_, path)| path.is_file())
        .collect()
}

impl From<SdError> for ComfyError {
    fn from(e: SdError) -> Self {
        match e {
            SdError::Cancelled => ComfyError::Cancelled,
            SdError::TimedOut => ComfyError::TimedOut,
            other => ComfyError::Failed(other.to_string()),
        }
    }
}

impl MediaQueue {
    /// Opens the queue under the manager's data folder, reloading jobs a restart interrupted or finished. `None` when the
    /// host has neither a `[media]` engine nor `[sd]` models.
    pub fn open(manager: Arc<Manager>) -> Option<Self> {
        let media = manager.media_config().cloned();
        let sd = manager.sd_config().cloned();
        if media.is_none() && sd.is_none() {
            return None;
        }
        let root = manager.data_dir().join("media");
        if media.is_some() {
            for dir in cogitator_core::config::MediaConfig::work_dirs(manager.data_dir()) {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        let keep_secs = media.as_ref().map(|m| m.keep_results_secs).or_else(|| sd.as_ref().map(|s| s.keep_results_secs)).unwrap_or(7 * 24 * 3600);
        let queue = Self {
            inner: Arc::new(Inner {
                dir: root.join("jobs"),
                comfy_output: root.join("comfyui").join("output"),
                model_dirs: media.as_ref().map(|media| {
                    let mut dirs = media.model_search_dirs();
                    dirs.push(media.comfyui_dir.join("models"));
                    dirs
                }).unwrap_or_default(),
                keep: Duration::from_secs(keep_secs),
                media,
                sd,
                mode: Mutex::new(None),
                manager,
                jobs: Mutex::new(HashMap::new()),
                seq: AtomicU64::new(0),
                wake: tokio::sync::Notify::new(),
                worker_started: AtomicBool::new(false),
                hashing: Mutex::new(HashSet::new()),
            }),
        };
        queue.inner.reload();
        if tokio::runtime::Handle::try_current().is_ok() {
            queue.ensure_worker();
        }
        Some(queue)
    }

    fn ensure_worker(&self) {
        if !self.inner.worker_started.swap(true, Ordering::SeqCst) {
            tokio::spawn(run_worker(self.inner.clone()));
        }
    }

    /// Accepts a request. The job starts as soon as the engine can take it.
    pub fn submit(&self, caller: &str, class: Class, request: &Value) -> Result<JobView, SubmitError> {
        self.submit_job(caller, class, request, None)
    }

    pub(crate) fn submit_shared(&self, caller: &str, class: Class, request: &Value, on_served: Arc<dyn Fn() + Send + Sync>) -> Result<JobView, SubmitError> {
        self.submit_job(caller, class, request, Some(on_served))
    }

    fn submit_job(&self, caller: &str, class: Class, request: &Value, on_served: Option<Arc<dyn Fn() + Send + Sync>>) -> Result<JobView, SubmitError> {
        let (task, mut params, images) = task_params(request).map_err(SubmitError::Invalid)?;
        if task == "video_to_video" {
            if on_served.is_some() {
                return Err(SubmitError::Invalid("video is unavailable through a share".into()));
            }
            for model in recipes::WAN_MODELS {
                if find_model(&self.inner.model_dirs, model.file).is_none() {
                    return Err(SubmitError::Invalid(format!("missing model file {}", model.file)));
                }
            }
        } else if params.model.as_deref() == Some(recipes::WAN_VACE) {
            return Err(SubmitError::Invalid("this model needs the video_to_video task".into()));
        }
        let backend = if task == "edit" {
            let model = params.model.as_deref().and_then(|name| self.inner.sd.as_ref()?.model(name))
                .ok_or_else(|| SubmitError::Invalid("edit jobs need an image-edit model; pick one with \"model\"".into()))?;
            if !model.edit || model.kind != SdKind::Image {
                return Err(SubmitError::Invalid(format!("model {} cannot edit images", model.name)));
            }
            Backend::Sd(model.clone())
        } else {
            self.inner.backend_for(params.model.as_deref()).map_err(SubmitError::Invalid)?
        };
        if let Backend::Sd(model) = backend {
            apply_sd_defaults(&mut params, &model, request);
            params.validate().map_err(SubmitError::Invalid)?;
        }
        let shared = on_served.is_some();
        let mut jobs = self.inner.jobs.lock().unwrap();
        if shared && jobs.values().filter(|job| job.shared()).count() >= MAX_SHARED_JOBS {
            let oldest = jobs.values().filter(|job| job.shared() && job.state.finished()).min_by_key(|job| job.seq);
            let Some(oldest) = oldest.map(|job| job.id.clone()) else {
                return Err(SubmitError::Invalid("the shared media queue is full".into()));
            };
            jobs.remove(&oldest);
        }
        let now = unix_now();
        let job = Job {
            id: new_id(),
            ledger_id: Some(self.inner.manager.jobs().and_then(|log| log.begin(crate::jobs::Kind::MediaJob, Some("/api/v1/media/jobs"), params.model.as_deref(), task)).map_err(|_| SubmitError::Invalid("The job log is unavailable.".into()))?.detach()),
            caller: caller.to_string(),
            class,
            seq: self.inner.seq.fetch_add(1, Ordering::SeqCst),
            task: task.to_string(),
            params,
            input_count: shared.then_some(images.len()),
            images,
            state: JobState::Queued,
            held: None,
            error: None,
            created: now,
            updated: now,
            files: Vec::new(),
            provenance: None,
            attempts: 0,
            cancel: Arc::default(),
            retry_at: Instant::now(),
            shared,
            on_served,
        };
        let view = self.inner.view_of(&job);
        self.inner.save(&job);
        jobs.insert(job.id.clone(), job);
        drop(jobs);
        self.ensure_worker();
        self.inner.wake.notify_one();
        Ok(view)
    }

    /// A job, if `caller` owns it.
    pub fn view(&self, caller: &str, id: &str) -> Option<JobView> {
        let jobs = self.inner.jobs.lock().unwrap();
        jobs.get(id).filter(|j| j.caller == caller).map(|j| self.inner.view_of(j))
    }

    /// The caller's jobs, newest first.
    pub fn list(&self, caller: &str) -> Vec<JobView> {
        let jobs = self.inner.jobs.lock().unwrap();
        let mut mine: Vec<&Job> = jobs.values().filter(|j| j.caller == caller).collect();
        mine.sort_by_key(|j| std::cmp::Reverse(j.seq));
        mine.into_iter().map(|j| self.inner.view_of(j)).collect()
    }

    /// The bytes and type of one result file.
    pub fn file(&self, caller: &str, id: &str, index: usize) -> Option<(Vec<u8>, String)> {
        let stored = {
            let jobs = self.inner.jobs.lock().unwrap();
            let job = jobs.get(id).filter(|j| j.caller == caller)?;
            job.files.get(index)?.clone()
        };
        if let Some(content) = stored.content {
            return Some((content.to_vec(), stored.content_type));
        }
        let bytes = std::fs::read(self.inner.dir.join(id).join(&stored.name)).ok()?;
        Some((bytes, stored.content_type))
    }

    /// The installed models in the shared folders, with any hash already computed filled in.
    pub fn models(&self) -> Vec<ModelEntry> {
        modelstore::scan(&self.inner.model_dirs, &|p| self.inner.cached_hash(p))
    }

    /// A model's preview picture and its media type, by the id `models` gave it.
    pub fn model_preview(&self, id: &str) -> Option<(Vec<u8>, String)> {
        let path = modelstore::preview_for(&self.inner.model_dirs, id)?;
        let bytes = std::fs::read(&path).ok()?;
        Some((bytes, content_type(&path.to_string_lossy()).to_string()))
    }

    /// Deletes finished jobs past their keep time now, instead of waiting for the worker's timer.
    pub fn sweep_now(&self) {
        self.inner.sweep();
    }

    /// Cancels a job. One that has not started is cancelled at once; a running one is interrupted and ends as `cancelled`.
    pub fn cancel(&self, caller: &str, id: &str) -> Option<JobView> {
        {
            let jobs = self.inner.jobs.lock().unwrap();
            let job = jobs.get(id).filter(|j| j.caller == caller)?;
            job.cancel.store(true, Ordering::SeqCst);
        }
        self.inner.update(id, |j| {
            if matches!(j.state, JobState::Queued | JobState::Held) {
                j.state = JobState::Cancelled;
                j.held = None;
            }
        });
        self.inner.wake.notify_one();
        self.view(caller, id)
    }
}

impl Inner {
    fn view_of(&self, j: &Job) -> JobView {
        JobView {
            id: j.id.clone(),
            task: j.task.clone(),
            inputs: j.input_count.unwrap_or(j.images.len()),
            state: j.state,
            held_reason: if j.state != JobState::Held { None } else if j.shared() { Some("temporarily busy".into()) } else { j.held.clone() },
            error: if j.shared() { j.error.as_ref().map(|_| "media job failed".into()) } else { j.error.clone() },
            created: j.created,
            updated: j.updated,
            files: j
                .files
                .iter()
                .enumerate()
                .map(|(i, f)| FileView { index: i, name: f.name.clone(), bytes: f.bytes, content_type: f.content_type.clone(), url: format!("/api/v1/media/jobs/{}/files/{i}", j.id) })
                .collect(),
            provenance: j.provenance.clone(),
        }
    }

    fn save(&self, job: &Job) {
        if job.shared() {
            return;
        }
        let dir = self.dir.join(&job.id);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        if let Ok(text) = serde_json::to_vec_pretty(job) {
            let tmp = dir.join("job.json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join("job.json"));
            }
        }
    }

    /// Changes a job under the lock, then writes it to disk. A change that would move a finished job to another state is
    /// dropped whole, so a late result never overwrites a cancel.
    fn update(&self, id: &str, change: impl FnOnce(&mut Job)) {
        let (snapshot, on_served) = {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(id) else { return };
            let mut next = job.clone();
            change(&mut next);
            if job.state.finished() && next.state != job.state {
                return;
            }
            if next.shared() && next.state.finished() {
                next.params.prompt.clear();
                next.images.clear();
            }
            if self.record_job(&mut next).is_err() {
                tracing::error!("The job log could not record a media job.");
                next.state = JobState::Failed;
                next.error = Some("The job log is unavailable.".into());
                if let Some(id) = &next.ledger_id
                    && let Ok(log) = self.manager.jobs()
                {
                    let _ = log.transition(id, crate::jobs::State::Failed, Some("job_log_unavailable"));
                }
            }
            next.updated = unix_now();
            let on_served = if next.state.finished() { next.on_served.take() } else { None };
            *job = next.clone();
            (next, on_served)
        };
        self.save(&snapshot);
        if snapshot.state == JobState::Done && let Some(on_served) = on_served {
            on_served();
        }
    }

    fn record_job(&self, job: &mut Job) -> std::io::Result<()> {
        use crate::jobs::{Kind, State};
        let log = self.manager.jobs()?;
        let previous = job.ledger_id.as_ref().and_then(|id| log.get(id));
        if previous.as_ref().is_some_and(|old| old.state.terminal()) && !job.state.finished() {
            let prior = previous.as_ref().unwrap();
            job.ledger_id = Some(log.retry(&prior.local_id)?.detach());
        } else if job.ledger_id.is_none() {
            job.ledger_id = Some(log.begin(Kind::MediaJob, Some("/api/v1/media/jobs"), job.params.model.as_deref(), &job.task)?.detach());
        }
        let id = job.ledger_id.as_ref().unwrap();
        let state = match job.state {
            JobState::Queued => State::Queued,
            JobState::Held => State::Stalled,
            JobState::Running => State::Running,
            JobState::Done => State::Done,
            JobState::Failed => State::Failed,
            JobState::Cancelled => State::Canceled,
        };
        log.transition(id, state, state.terminal().then_some(match state { State::Done => "completed", State::Canceled => "canceled", _ => "media_failed" }))?;
        if let Some(reason) = &job.held {
            log.progress(id, if job.shared() { "temporarily busy" } else { reason });
        }
        Ok(())
    }

    fn state_of(&self, id: &str) -> Option<JobState> {
        self.jobs.lock().unwrap().get(id).map(|j| j.state)
    }

    /// Loads the jobs a previous run left on disk. Work that had not finished is queued again.
    fn reload(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut jobs = self.jobs.lock().unwrap();
        for entry in entries.flatten() {
            let Ok(text) = std::fs::read(entry.path().join("job.json")) else { continue };
            let Ok(mut job) = serde_json::from_slice::<Job>(&text) else { continue };
            if job.shared() {
                let _ = std::fs::remove_dir_all(entry.path());
                continue;
            }
            if !job.state.finished() {
                job.state = JobState::Queued;
                job.held = None;
            }
            if self.record_job(&mut job).is_err() {
                job.state = JobState::Failed;
                job.error = Some("The job log is unavailable.".into());
            }
            self.save(&job);
            job.retry_at = Instant::now();
            self.seq.fetch_max(job.seq + 1, Ordering::SeqCst);
            jobs.insert(job.id.clone(), job);
        }
    }

    /// Interactive jobs lead the queue so waiting users do not sit behind queued automated work. A held job waits out its backoff.
    fn next_ready(&self) -> Option<String> {
        let now = Instant::now();
        let jobs = self.jobs.lock().unwrap();
        jobs.values()
            .filter(|j| match j.state {
                JobState::Queued => true,
                JobState::Held => j.retry_at <= now,
                _ => false,
            })
            .min_by_key(|j| (j.class != Class::Interactive, j.class == Class::Low, j.seq))
            .map(|j| j.id.clone())
    }

    /// Deletes finished jobs older than the keep time.
    fn sweep(&self) {
        let cutoff = unix_now().saturating_sub(self.keep.as_secs());
        let stale: Vec<String> = {
            let jobs = self.jobs.lock().unwrap();
            jobs.values().filter(|j| j.state.finished() && j.updated < cutoff).map(|j| j.id.clone()).collect()
        };
        for id in stale {
            self.jobs.lock().unwrap().remove(&id);
            let _ = std::fs::remove_dir_all(self.dir.join(&id));
        }
    }

    async fn process(self: &Arc<Self>, id: &str) {
        let ledger_id = self.jobs.lock().unwrap().get(id).and_then(|j| j.ledger_id.clone());
        let context = ledger_id.and_then(|id| self.manager.jobs().ok().and_then(|log| log.context(&id))).unwrap_or_default();
        crate::jobs::CONTEXT.scope(context, self.process_job(id)).await;
    }

    async fn process_job(self: &Arc<Self>, id: &str) {
        let Some((class, params, cancel, shared)) = ({
            let jobs = self.jobs.lock().unwrap();
            jobs.get(id).map(|j| (j.class, j.params.clone(), j.cancel.clone(), j.shared()))
        }) else {
            return;
        };
        if cancel.load(Ordering::SeqCst) {
            self.update(id, |j| j.state = JobState::Cancelled);
            return;
        }
        let backend = match self.backend_for(params.model.as_deref()) {
            Ok(backend) => backend,
            Err(why) => {
                self.update(id, |j| {
                    j.state = JobState::Failed;
                    j.error = Some(why);
                });
                return;
            }
        };
        let engine_id = backend.engine_id();
        let mode = match self.plan(class, &backend) {
            MediaPlan::Held(why) => {
                self.release_models(&backend).await;
                self.hold(id, format!("the machine is kept free right now: {why}"));
                return;
            }
            MediaPlan::Gentle => MediaMode::Gentle,
            MediaPlan::Full => MediaMode::Full,
        };
        // Only ComfyUI has modes; a stable-diffusion.cpp server is started the same way whoever is at the machine.
        if matches!(backend, Backend::Comfy) {
            self.settle_mode(mode).await;
        }
        let lease = match self.manager.ensure_loaded(&engine_id, class).await {
            Ok(lease) => lease,
            Err(e @ (LoadError::Deferred | LoadError::NoCapacity | LoadError::GateClosed(_) | LoadError::Preempted(_))) => {
                let reason = match &e {
                    LoadError::Deferred => "waiting for a language model to finish, since this job would have to unload it".to_string(),
                    LoadError::NoCapacity => "not enough memory is free right now".to_string(),
                    LoadError::GateClosed(why) => format!("the GPU is kept free right now: {why}"),
                    _ => e.to_string(),
                };
                self.hold(id, reason);
                return;
            }
            Err(e) => {
                let why = match e {
                    LoadError::NotFound => "the media engine is not configured on this host".to_string(),
                    other => other.to_string(),
                };
                self.update(id, |j| {
                    j.state = JobState::Failed;
                    j.error = Some(why);
                });
                return;
            }
        };
        if self.state_of(id).is_none_or(JobState::finished) {
            return;
        }
        self.update(id, |j| {
            j.state = JobState::Running;
            j.held = None;
        });
        if self.state_of(id) != Some(JobState::Running) {
            return;
        }
        let preempted = Arc::new(AtomicBool::new(false));
        let outcome = tokio::select! {
            biased;
            _ = lease.preempted() => {
                self.hold(id, "preempted: interactive work needs the memory; retry elsewhere".to_string());
                return;
            }
            outcome = self.generate(&backend, lease.port, id, &params, &cancel, &preempted, shared) => outcome,
        };
        if lease.is_preempted() {
            self.hold(id, "preempted: interactive work needs the memory; retry elsewhere".to_string());
            return;
        }
        drop(lease);
        // A game or the owner's pause interrupts a running job; the person merely arriving does not (that is what Gentle is for).
        // The job goes back to waiting and starts over when the machine is free again.
        if matches!(outcome, Err(ComfyError::Cancelled)) && !cancel.load(Ordering::SeqCst) && preempted.load(Ordering::SeqCst) {
            let why = self.preempting().unwrap_or_else(|| "a game or the owner's pause".to_string());
            self.release_models(&backend).await;
            self.hold(id, format!("interrupted: {why}"));
            return;
        }
        match outcome {
            Ok((files, _)) if shared && files.iter().map(|file| file.bytes).sum::<u64>() > MAX_SHARED_RESULT => {
                self.update(id, |j| {
                    j.state = JobState::Failed;
                    j.error = Some("shared media result is too large".into());
                });
            }
            Ok((files, provenance)) => {
                self.update(id, |j| {
                    j.state = JobState::Done;
                    j.files = files;
                    j.provenance = provenance;
                    j.error = None;
                });
                if !shared {
                    self.hash_models_in_background(id, self.model_paths(&backend, &params));
                }
            }
            Err(ComfyError::Cancelled) => self.update(id, |j| j.state = JobState::Cancelled),
            Err(e) => self.update(id, |j| {
                j.state = JobState::Failed;
                j.error = Some(e.to_string());
            }),
        }
    }

    /// Why media work must stop now: the owner's pause or a running game. Without a gate nothing does.
    fn preempting(&self) -> Option<String> {
        self.manager.gate()?.media_hold()
    }

    /// The state this job runs in. Without a gate nothing senses the person, so a background job runs Gentle and a job someone
    /// started and waits on runs Full.
    fn plan(&self, class: Class, backend: &Backend) -> MediaPlan {
        let (need_mb, ram_floor_mb) = match backend {
            Backend::Comfy => self.media.as_ref().map_or((0, SD_RAM_FLOOR_MB), |m| (m.memory_mb, m.ram_floor_mb)),
            Backend::Sd(model) => (model.memory_mb, SD_RAM_FLOOR_MB),
        };
        match self.manager.gate() {
            Some(gate) => gate.media_plan(class, self.manager.is_loaded(&backend.engine_id()), need_mb, ram_floor_mb),
            None if class == Class::Low => MediaPlan::Gentle,
            None => MediaPlan::Full,
        }
    }

    /// Puts ComfyUI into `wanted` before the job starts. The flags are fixed at launch, so a stopped engine is given the right
    /// ones and a running one is restarted only to become gentler: a Full engine that a background job meets with the person at
    /// the desk. Going the other way would cost a cold start (the models come off a hard disk) for speed nobody is waiting on.
    async fn settle_mode(&self, wanted: MediaMode) {
        let current = if self.manager.is_loaded(MEDIA_ENGINE_ID) { *self.mode.lock().unwrap() } else { None };
        if current == Some(MediaMode::Full) && wanted == MediaMode::Gentle {
            if self.manager.has_outside_work(MEDIA_ENGINE_ID).await {
                return;
            }
            tracing::info!("restarting the media engine in Gentle mode because a person is at the machine");
            if self.manager.unload(MEDIA_ENGINE_ID).await != Unload::Done {
                return;
            }
        }
        if self.manager.is_loaded(MEDIA_ENGINE_ID) {
            return;
        }
        let Some(media) = &self.media else { return };
        let configured = self.manager.reconfigure(media.engine(self.manager.data_dir(), wanted)).await;
        *self.mode.lock().unwrap() = configured.then_some(wanted);
    }

    /// Gives the card back for a game: ComfyUI is asked to let go of its models and video memory without stopping the process,
    /// so the next job reloads (from the disk cache) instead of paying for Python's start as well.
    async fn release_models(&self, backend: &Backend) {
        let id = backend.engine_id();
        if !self.manager.is_loaded(&id) {
            return;
        }
        match backend {
            Backend::Comfy => {
                if let Some(engine) = self.manager.engine_config(&id) {
                    let _ = ComfyClient::local(engine.port).free().await;
                }
            }
            // A stable-diffusion.cpp server cannot drop its model and keep running, so it stops; the next job starts it.
            Backend::Sd(_) => {
                self.manager.unload(&id).await;
            }
        }
    }

    /// Sends a job back to waiting with the reason, retrying after a backoff that grows with each hold.
    fn hold(&self, id: &str, reason: String) {
        self.update(id, |j| {
            if j.state == JobState::Running
                && let Some(id) = &j.ledger_id
                && let Ok(log) = self.manager.jobs()
                && log.transition(id, crate::jobs::State::Canceled, Some("preempted")).is_err()
            {
                tracing::error!("The job log could not record a preempted media job.");
            }
            j.attempts += 1;
            j.retry_at = Instant::now() + hold_backoff(j.attempts);
            j.state = JobState::Held;
            j.held = Some(reason);
        });
    }

    /// A check the engines poll while a job runs: true once the caller cancelled it, or a game or the owner's pause needs the
    /// machine (and then `preempted` says which).
    fn stop_check(&self, cancel: &Arc<AtomicBool>, preempted: &Arc<AtomicBool>) -> impl Fn() -> bool + use<> {
        let flag = cancel.clone();
        let manager = self.manager.clone();
        let preempted = preempted.clone();
        move || {
            if flag.load(Ordering::SeqCst) {
                return true;
            }
            let hold = manager.gate().is_some_and(|g| g.media_hold().is_some());
            if hold {
                preempted.store(true, Ordering::SeqCst);
            }
            hold
        }
    }

    /// Which engine makes a job: the model it names, else the first image model `[sd]` lists, else the ComfyUI recipe.
    fn backend_for(&self, model: Option<&str>) -> Result<Backend, String> {
        let sd = self.sd.as_ref();
        match model {
            Some(name) => {
                if name == recipes::WAN_VACE {
                    return self.media.as_ref().map(|_| Backend::Comfy)
                        .ok_or_else(|| "this host has no ComfyUI engine".into());
                }
                if let Some(found) = sd.and_then(|s| s.model(name)) {
                    return Ok(Backend::Sd(found.clone()));
                }
                if name == MEDIA_ENGINE_ID && self.media.is_some() {
                    return Ok(Backend::Comfy);
                }
                Err(format!("unknown model {name:?}; this host offers: {}", self.model_names().join(", ")))
            }
            None => match sd.and_then(|s| s.models.iter().find(|m| m.kind == SdKind::Image)) {
                Some(found) => Ok(Backend::Sd(found.clone())),
                None if self.media.is_some() => Ok(Backend::Comfy),
                None => Err("this host has no image model".to_string()),
            },
        }
    }

    /// The model names a job may ask for.
    fn model_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.sd.iter().flat_map(|s| s.models.iter().map(|m| m.name.clone())).collect();
        if self.media.is_some() {
            names.push(MEDIA_ENGINE_ID.to_string());
        }
        names
    }

    /// The model files a backend loads, in the order its provenance lists them; `None` where a file was not found.
    fn model_paths(&self, backend: &Backend, params: &CreateParams) -> Vec<Option<PathBuf>> {
        match backend {
            Backend::Comfy => comfy_models(params).iter().map(|m| find_model(&self.model_dirs, m.file)).collect(),
            Backend::Sd(model) => sd_model_files(model).into_iter().map(|(_, path)| Some(path)).collect(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate(&self, backend: &Backend, port: u16, id: &str, params: &CreateParams, cancel: &Arc<AtomicBool>, preempted: &Arc<AtomicBool>, shared: bool) -> Result<(Vec<StoredFile>, Option<Value>), ComfyError> {
        let stop = self.stop_check(cancel, preempted);
        match backend {
            Backend::Comfy => self.generate_comfy(&ComfyClient::local(port), id, params, stop, shared).await,
            Backend::Sd(model) => self.generate_sd(&SdClient::local(port), model, id, params, stop, shared).await,
        }
    }

    async fn generate_sd(&self, client: &SdClient, model: &SdModel, id: &str, params: &CreateParams, stop: impl Fn() -> bool, shared: bool) -> Result<(Vec<StoredFile>, Option<Value>), ComfyError> {
        let sample = sdcpp::Sample { prompt: &params.prompt, width: params.width, height: params.height, steps: params.steps, seed: params.seed, cfg: model.cfg, sampler: model.sampler.as_deref() };
        let images = self.jobs.lock().unwrap().get(id).map(|j| j.images.clone()).unwrap_or_default();
        let mut body = match model.kind {
            SdKind::Image if !images.is_empty() => sdcpp::image_request_with_refs(&sample, Some(&images)),
            SdKind::Image => sdcpp::image_request(&sample),
            SdKind::Video => sdcpp::video_request(&sample, params.frames.unwrap_or(33), params.fps.unwrap_or(16)),
        };
        sdcpp::sampling_extras(&mut body, model.sigmas.as_deref(), model.scheduler.as_deref());
        let job = client.submit(model.kind, &body).await?;
        let made = client.wait(&job, JOB_DEADLINE, stop).await?;
        let mut stored = Vec::new();
        for (i, file) in made.into_iter().enumerate() {
            stored.push(self.keep_file(id, format!("{i}.{}", file.ext), file.bytes.into(), shared)?);
        }
        Ok((stored, (!shared).then(|| self.sd_provenance(model, params))))
    }

    fn sd_provenance(&self, model: &SdModel, params: &CreateParams) -> Value {
        let models: Vec<Value> = sd_model_files(model)
            .into_iter()
            .map(|(role, path)| {
                let md = std::fs::metadata(&path).ok();
                json!({"role": role, "file": path.file_name().map(|n| n.to_string_lossy().into_owned()), "size": md.as_ref().map(|m| m.len()), "modified": md.as_ref().and_then(mtime_secs), "sha256": self.cached_hash(&path)})
            })
            .collect();
        let version = self.sd.as_ref().and_then(|s| s.command.parent()).and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned());
        let mut parameters = params.as_json();
        parameters["cfg"] = json!(model.cfg);
        parameters["sampler"] = json!(model.sampler);
        if let Some(sigmas) = &model.sigmas { parameters["sigmas"] = json!(sigmas); }
        if let Some(scheduler) = &model.scheduler { parameters["scheduler"] = json!(scheduler); }
        json!({
            "recipe": format!("sd-{}", model.name),
            "recipe_version": 1,
            "engine": {"name": "stable-diffusion.cpp", "version": version},
            "models": models,
            "loras": [],
            "seed": params.seed,
            "parameters": parameters,
        })
    }

    async fn generate_comfy(&self, client: &ComfyClient, id: &str, params: &CreateParams, stop: impl Fn() -> bool, shared: bool) -> Result<(Vec<StoredFile>, Option<Value>), ComfyError> {
        let output = format!("cogitator/{id}");
        let input = if params.model.as_deref() == Some(recipes::WAN_VACE) {
            let encoded = self.jobs.lock().unwrap().get(id).and_then(|job| job.images.first()).cloned()
                .ok_or_else(|| ComfyError::Failed("the job is missing its reference video".into()))?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)
                .map_err(|_| ComfyError::Failed("the reference video is invalid".into()))?;
            let filename = format!("{id}.mp4");
            let path = self.comfy_output.with_file_name("input").join(&filename);
            std::fs::write(&path, bytes).map_err(|e| ComfyError::Failed(format!("cannot stage the reference video: {e}")))?;
            Some((path, filename))
        } else { None };
        let mut graph = match &input {
            Some((_, filename)) => recipes::wan_graph(params, filename, &output),
            None => recipes::create_graph(params, &output),
        };
        if shared {
            graph["save"] = json!({"class_type": "PreviewImage", "inputs": {"images": ["dec", 0]}});
        }
        let outputs = async {
            let prompt_id = client.submit(&graph).await?;
            client.wait(&prompt_id, JOB_DEADLINE, stop).await
        }.await;
        if let Some((path, _)) = input {
            let _ = std::fs::remove_file(path);
        }
        let outputs = outputs?;
        if outputs.is_empty() {
            return Err(ComfyError::Failed("the job finished without saving anything".into()));
        }
        let mut stored = Vec::new();
        for (i, file) in outputs.iter().enumerate() {
            let bytes = client.fetch(file).await;
            if shared {
                self.remove_engine_copy(file, "temp");
            }
            let bytes = bytes?;
            let ext = Path::new(&file.filename).extension().and_then(|e| e.to_str()).unwrap_or("bin");
            stored.push(self.keep_file(id, format!("{i}.{ext}"), bytes.into(), shared)?);
            self.remove_engine_copy(file, "output");
        }
        if shared {
            return Ok((stored, None));
        }
        let engine_version = client.system_stats().await.ok().and_then(|s| s["system"]["comfyui_version"].as_str().map(str::to_string));
        Ok((stored, Some(self.provenance(params, engine_version))))
    }

    fn keep_file(&self, id: &str, name: String, bytes: bytes::Bytes, shared: bool) -> Result<StoredFile, ComfyError> {
        let size = bytes.len() as u64;
        if !shared {
            let job_dir = self.dir.join(id);
            std::fs::create_dir_all(&job_dir).and_then(|()| std::fs::write(job_dir.join(&name), &bytes))
                .map_err(|e| ComfyError::Failed(format!("cannot keep the result: {e}")))?;
        }
        Ok(StoredFile { content_type: content_type(&name).to_string(), bytes: size, name, content: shared.then_some(bytes) })
    }

    /// The gateway already has the result by the time it removes the engine's copy.
    fn remove_engine_copy(&self, file: &OutputFile, kind: &str) {
        let escapes = file.subfolder.contains("..") || file.subfolder.starts_with(['/', '\\']) || file.subfolder.contains(':');
        if file.kind != kind || file.filename.contains(['/', '\\', ':']) || escapes {
            return;
        }
        let dir = self.comfy_output.with_file_name(kind);
        let _ = std::fs::remove_file(dir.join(&file.subfolder).join(&file.filename));
    }

    fn provenance(&self, params: &CreateParams, engine_version: Option<String>) -> Value {
        let models: Vec<Value> = comfy_models(params)
            .iter()
            .map(|m| {
                let found = find_model(&self.model_dirs, m.file);
                let (size, modified) = found.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|md| (Some(md.len()), md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()))).unwrap_or((None, None));
                let sha256 = found.as_ref().and_then(|p| self.cached_hash(p));
                json!({"role": m.role, "file": m.file, "size": size, "modified": modified, "sha256": sha256})
            })
            .collect();
        json!({
            "recipe": if params.model.as_deref() == Some(recipes::WAN_VACE) { recipes::WAN_VACE } else { CREATE_RECIPE },
            "recipe_version": if params.model.as_deref() == Some(recipes::WAN_VACE) { 1 } else { CREATE_VERSION },
            "engine": {"name": "comfyui", "version": engine_version},
            "models": models,
            "loras": [],
            "seed": params.seed,
            "parameters": params.as_json(),
        })
    }

    fn hash_cache_path(&self) -> PathBuf {
        self.dir.join("model-hashes.json")
    }

    /// A model's hash if it was computed before for the same file (same path, size and modified time).
    fn cached_hash(&self, path: &Path) -> Option<String> {
        let cache: Value = serde_json::from_slice(&std::fs::read(self.hash_cache_path()).ok()?).ok()?;
        let entry = cache.get(path.to_string_lossy().as_ref())?;
        let md = std::fs::metadata(path).ok()?;
        (entry["size"].as_u64() == Some(md.len()) && entry["modified"].as_u64() == mtime_secs(&md)).then(|| entry["sha256"].as_str().map(str::to_string))?
    }

    /// Hashes any model file the job used that has no cached hash yet, then fills the hashes into the job's provenance. A
    /// model is several gigabytes, so this runs in the background; a job is already `done` while it works.
    fn hash_models_in_background(self: &Arc<Self>, id: &str, paths: Vec<Option<PathBuf>>) {
        let missing: Vec<PathBuf> = paths
            .iter()
            .flatten()
            .filter(|p| self.cached_hash(p).is_none())
            .filter(|p| self.hashing.lock().unwrap().insert((*p).clone()))
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let me = self.clone();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || {
            for path in missing {
                if let Some(sum) = sha256_file(&path) {
                    me.remember_hash(&path, &sum);
                }
                me.hashing.lock().unwrap().remove(&path);
            }
            me.fill_hashes(&id, &paths);
        });
    }

    fn remember_hash(&self, path: &Path, sum: &str) {
        let Ok(md) = std::fs::metadata(path) else { return };
        let mut cache: Value = std::fs::read(self.hash_cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
        cache[path.to_string_lossy().as_ref()] = json!({"size": md.len(), "modified": mtime_secs(&md), "sha256": sum});
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.hash_cache_path(), serde_json::to_vec_pretty(&cache).unwrap_or_default());
    }

    fn fill_hashes(&self, id: &str, paths: &[Option<PathBuf>]) {
        let hashes: Vec<Option<String>> = paths.iter().map(|p| p.as_ref().and_then(|p| self.cached_hash(p))).collect();
        self.update(id, |j| {
            if let Some(models) = j.provenance.as_mut().and_then(|p| p["models"].as_array_mut()) {
                for (entry, hash) in models.iter_mut().zip(&hashes) {
                    if entry["sha256"].is_null()
                        && let Some(h) = hash
                    {
                        entry["sha256"] = json!(h);
                    }
                }
            }
        });
    }
}

fn mtime_secs(md: &std::fs::Metadata) -> Option<u64> {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs())
}

/// Looks for a model file by name under the configured folders, a few levels deep.
fn find_model(dirs: &[PathBuf], file: &str) -> Option<PathBuf> {
    fn walk(dir: &Path, file: &str, depth: u32) -> Option<PathBuf> {
        let direct = dir.join(file);
        if direct.is_file() {
            return Some(direct);
        }
        if depth == 0 {
            return None;
        }
        std::fs::read_dir(dir).ok()?.flatten().filter(|e| e.path().is_dir()).find_map(|e| walk(&e.path(), file, depth - 1))
    }
    dirs.iter().find_map(|d| walk(d, file, 4))
}

fn sha256_file(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex::encode(hasher.finalize()))
}

async fn run_worker(inner: Arc<Inner>) {
    let mut last_sweep = Instant::now();
    loop {
        if let Some(id) = inner.next_ready() {
            inner.process(&id).await;
            // A held job should not spin: if everything left is held, the loop below sleeps until the next wake or tick.
            if inner.state_of(&id) == Some(JobState::Held) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        } else {
            tokio::select! {
                _ = inner.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
        if last_sweep.elapsed() > Duration::from_secs(600) {
            inner.sweep();
            last_sweep = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> String {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn edit_queue(dir: &Path) -> MediaQueue {
        let mut cfg: cogitator_core::config::Config = toml::from_str("data_dir = 'unused'\n[sd]\ncommand = 'unused'\n[[sd.models]]\nname = 'editor'\nmemory_mb = 1\nedit = true\nsteps = 8\n[[sd.models]]\nname = 'creator'\nmemory_mb = 1\n[[sd.models]]\nname = 'video'\nmemory_mb = 1\nkind = 'video'\nedit = true\n").unwrap();
        cfg.data_dir = dir.to_path_buf();
        MediaQueue::open(Manager::new(&cfg)).unwrap()
    }

    #[test]
    fn edit_inputs_reject_missing_empty_excessive_large_or_invalid_images() {
        for images in [Value::Null, json!([]), json!("aGk="), json!([1]), json!(["!!!"]), json!(["data:image/png,aGk="]), json!(vec!["aGk="; 5])] {
            assert!(task_params(&json!({"task": "edit", "prompt": "x", "images": images})).unwrap_err().contains("images"));
        }
        assert!(task_params(&json!({"task": "edit", "prompt": "x"})).unwrap_err().contains("images"));
        let large = base64::engine::general_purpose::STANDARD.encode(vec![0; MAX_INPUT_BYTES + 1]);
        assert!(task_params(&json!({"task": "edit", "prompt": "x", "images": [large]})).unwrap_err().contains("12 MB"));
        for images in [Value::Null, json!([]), json!(["aGk="])] {
            assert_eq!(task_params(&json!({"prompt": "x", "images": images})).unwrap_err(), "create jobs do not accept images");
        }
        assert!(task_params(&json!({"task": "other", "prompt": "x"})).unwrap_err().contains("create, edit"));
        assert_eq!(task_params(&json!({"task": "edit", "images": ["aGk="]})).unwrap_err(), "an edit job needs a prompt");
    }

    #[test]
    fn edit_inputs_strip_data_urls_and_use_only_the_first_images_size() {
        let image = png(777, 519);
        let request = json!({"task": "edit", "prompt": "  a fox ", "images": [format!("data:image/png;base64,{image}"), png(256, 256), image, "aGk="], "seed": 7, "steps": 8});
        let (task, params, images) = task_params(&request).unwrap();
        assert_eq!(task, "edit");
        assert_eq!((params.prompt.as_str(), params.width, params.height, params.steps, params.seed), ("a fox", 784, 512, 8, 7));
        assert_eq!(images, [image.clone(), png(256, 256), image.clone(), "aGk=".into()]);
        let (_, params, _) = task_params(&json!({"task": "edit", "prompt": "x", "images": [png(1, u32::MAX)], "width": null})).unwrap();
        assert_eq!((params.width, params.height), (256, 2048));
        let (_, params, _) = task_params(&json!({"task": "edit", "prompt": "x", "images": [png(777, 519)], "width": 768})).unwrap();
        assert_eq!((params.width, params.height), (768, 512));
        let (_, params, _) = task_params(&json!({"task": "edit", "prompt": "x", "images": ["aGk="]})).unwrap();
        assert_eq!((params.width, params.height), (1024, 1024));
        assert!(task_params(&json!({"task": "edit", "prompt": "x", "images": [image], "height": 519})).unwrap_err().contains("height"));
    }

    #[test]
    fn jpeg_headers_supply_dimensions_and_truncated_headers_have_no_size() {
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xc2\0\x0b\x08\x02\x00\x03\x00\x01\x01\x11\0";
        assert_eq!(image_size(jpeg), Some((768, 512)));
        let encoded = base64::engine::general_purpose::STANDARD.encode(jpeg);
        let (_, params, _) = task_params(&json!({"task": "edit", "prompt": "x", "images": [encoded]})).unwrap();
        assert_eq!((params.width, params.height), (768, 512));
        for end in 0..jpeg.len() { assert_eq!(image_size(&jpeg[..end]), None); }
        assert_eq!(image_size(b"\xff\xd8\xff\xe0\0\x01"), None);
        assert_eq!(image_size(b"\xff\xd8\xff\xda"), None);
        let bytes = base64::engine::general_purpose::STANDARD.decode(png(0, 512)).unwrap();
        assert_eq!(image_size(&bytes), None);
        let bytes = base64::engine::general_purpose::STANDARD.decode(png(512, 768)).unwrap();
        for end in 0..bytes.len() { assert_eq!(image_size(&bytes[..end]), None); }
    }

    #[test]
    fn create_parameters_keep_the_existing_defaults_and_validation() {
        let request = json!({"prompt": "a fox", "seed": 7});
        let (task, params, images) = task_params(&request).unwrap();
        assert_eq!(task, "create");
        assert_eq!(params, CreateParams::from_request(&request).unwrap());
        assert!(images.is_empty());
        assert!(task_params(&json!({"prompt": "x", "width": 777})).unwrap_err().contains("width"));
    }

    #[tokio::test]
    async fn edit_jobs_require_an_explicit_image_model_that_can_edit() {
        let dir = tempfile::tempdir().unwrap();
        let queue = edit_queue(dir.path());
        for model in [Value::Null, json!("comfyui"), json!("missing")] {
            let error = queue.submit("test", Class::Normal, &json!({"task": "edit", "prompt": "x", "images": ["aGk="], "model": model})).unwrap_err();
            assert_eq!(error.to_string(), "edit jobs need an image-edit model; pick one with \"model\"");
        }
        for model in ["creator", "video"] {
            let error = queue.submit("test", Class::Normal, &json!({"task": "edit", "prompt": "x", "images": ["aGk="], "model": model})).unwrap_err();
            assert_eq!(error.to_string(), format!("model {model} cannot edit images"));
        }
    }

    #[tokio::test]
    async fn edit_inputs_survive_reload_stay_out_of_views_and_expire_with_results() {
        let dir = tempfile::tempdir().unwrap();
        let queue = edit_queue(dir.path());
        let view = queue.submit("test", Class::Normal, &json!({"task": "edit", "prompt": "x", "model": "editor", "images": [png(768, 512)]})).unwrap();
        assert_eq!(view.inputs, 1);
        let public = serde_json::to_value(&view).unwrap();
        assert!(public.get("images").is_none());
        let path = queue.inner.dir.join(&view.id);
        let stored: Job = serde_json::from_slice(&std::fs::read(path.join("job.json")).unwrap()).unwrap();
        assert_eq!(stored.images, [png(768, 512)]);
        assert_eq!((stored.params.width, stored.params.height, stored.params.steps), (768, 512, 8));
        let reloaded = edit_queue(dir.path());
        assert_eq!(reloaded.view("test", &view.id).unwrap().inputs, 1);
        assert_eq!(reloaded.inner.jobs.lock().unwrap()[&view.id].images, stored.images);
        assert!(reloaded.view("other", &view.id).is_none());
        let mut legacy = serde_json::to_value(&stored).unwrap();
        legacy.as_object_mut().unwrap().remove("images");
        assert!(serde_json::from_value::<Job>(legacy).unwrap().images.is_empty());
        {
            let mut jobs = reloaded.inner.jobs.lock().unwrap();
            let job = jobs.get_mut(&view.id).unwrap();
            job.state = JobState::Done;
            job.updated = 0;
        }
        reloaded.sweep_now();
        assert!(!path.exists());
        assert!(reloaded.view("test", &view.id).is_none());
    }

    #[test]
    fn a_held_job_waits_longer_each_time_up_to_a_minute() {
        let waits: Vec<u64> = (1..=7).map(|n| hold_backoff(n).as_secs()).collect();
        assert_eq!(waits, [5, 10, 20, 40, 60, 60, 60]);
    }

    #[test]
    fn result_files_get_their_media_type() {
        assert_eq!(content_type("0.png"), "image/png");
        assert_eq!(content_type("0.JPG"), "image/jpeg");
        assert_eq!(content_type("clip.mp4"), "video/mp4");
        assert_eq!(content_type("x.bin"), "application/octet-stream");
    }

    #[test]
    fn a_model_is_found_a_few_folders_down() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("m.safetensors"), b"abc").unwrap();
        assert_eq!(find_model(&[dir.path().to_path_buf()], "m.safetensors"), Some(deep.join("m.safetensors")));
        assert_eq!(find_model(&[dir.path().to_path_buf()], "other.safetensors"), None);
        assert_eq!(sha256_file(&deep.join("m.safetensors")).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
