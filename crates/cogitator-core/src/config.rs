use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    /// This machine's name in the fleet. Responses say which host served them, and peers know it by this name.
    #[serde(default)]
    pub name: Option<String>,
    /// Other Cogitators this one may hand work to. A role chain names them as `model@peer`.
    #[serde(default)]
    pub peers: Vec<PeerConfig>,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub ledger: LedgerConfig,
    #[serde(default)]
    pub engines: Vec<EngineConfig>,
    #[serde(default)]
    pub roles: Vec<RoleConfig>,
    /// How to serve an installed catalog model that has no `[[engines]]` entry, by catalog kind
    /// (`text`, `vision`, `embedding`, `speech`). A kind with no template is never registered.
    #[serde(default)]
    pub register: std::collections::HashMap<String, RegisterTemplate>,
    /// The first port tried for registered engines.
    #[serde(default = "default_port_base")]
    pub register_port_base: u16,
    /// When the GPU may be used by engines marked `gated`. Unset, nothing is gated.
    #[serde(default)]
    pub gate: Option<GateConfig>,
    /// Image, video and voice generation through a ComfyUI install Cogitator supervises. Unset, there is no media engine.
    #[serde(default)]
    pub media: Option<MediaConfig>,
    /// Image and video models run by stable-diffusion.cpp's `sd-server`, one supervised engine per model. Unset, there are none.
    #[serde(default)]
    pub sd: Option<SdConfig>,
    /// Sign-in through Cloudflare Access: a request that carries a valid Access token for one of these emails is a manager
    /// without a key. Unset, only keys open the gateway.
    #[serde(default)]
    pub access: Option<AccessConfig>,
    /// Limits for memory leases, which other programs request to get video memory.
    #[serde(default)]
    pub lease: LeaseConfig,
    #[serde(flatten)]
    pub sharing: ShareConfig,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ShareConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare: Option<CloudflareConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_share_request: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_cloudflare_connecting_ip: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CloudflareConfig {
    pub account_id: String,
    pub api_token_env: Option<String>,
    pub api_token_file: Option<PathBuf>,
}

/// Cloudflare Access sign-in for people. Machines keep using keys.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccessConfig {
    /// The Zero Trust team domain, such as `example.cloudflareaccess.com`.
    pub team_domain: String,
    /// One audience tag or a list of tags for the Access applications this gateway trusts.
    pub aud: AccessAudience,
    /// Emails that may manage this machine. An Access sign-in by anyone else gets no rights here.
    pub manage_emails: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum AccessAudience {
    Single(String),
    Multiple(Vec<String>),
}

impl AccessAudience {
    pub fn tags(&self) -> &[String] {
        match self {
            Self::Single(tag) => std::slice::from_ref(tag),
            Self::Multiple(tags) => tags,
        }
    }
}

/// The ComfyUI engine behind media generation. Cogitator starts it on demand on 127.0.0.1, keeps it for `idle_ttl_secs`
/// after the last job, and never passes the flags that turn dynamic VRAM off, so the desktop keeps its share of the card.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MediaConfig {
    /// The store follows the owner's disk choice instead of the engine's install folder.
    #[serde(default)]
    pub store_dir: Option<PathBuf>,
    #[serde(default)]
    pub samples: SamplesConfig,
    /// The ComfyUI folder (the one holding `main.py`).
    pub comfyui_dir: PathBuf,
    /// The Python that runs it. Unset, the install's own `venv` is used.
    #[serde(default)]
    pub python: Option<PathBuf>,
    /// An `extra_model_paths.yaml` pointing ComfyUI at the shared model folders.
    #[serde(default)]
    pub model_paths: Option<PathBuf>,
    /// Folders searched (a few levels deep) for the model files a job names, so provenance can record each one's size and hash.
    #[serde(default)]
    pub model_dirs: Vec<PathBuf>,
    #[serde(default = "default_media_port")]
    pub port: u16,
    /// What the engine counts for on the memory ledger while loaded, in MB.
    #[serde(default = "default_media_memory")]
    pub memory_mb: u64,
    #[serde(default = "default_priority")]
    pub priority: u8,
    /// Seconds ComfyUI stays loaded after its last job. Long by default: a cold start reads the models from disk.
    #[serde(default = "default_media_idle")]
    pub idle_ttl_secs: u64,
    #[serde(default = "default_media_startup")]
    pub startup_timeout_secs: u64,
    /// Gentle mode: video memory ComfyUI leaves free for the desktop, in GB (`--reserve-vram`). The default is a first guess
    /// until the desk measurement sizes it. Full mode passes no reserve flag, so ComfyUI uses its own small default.
    #[serde(default = "default_gentle_reserve")]
    pub reserve_vram_gb: Option<f32>,
    /// Gentle mode: cap on the RAM ComfyUI keeps for models it has moved off the GPU, in GB (`--cache-ram`).
    #[serde(default)]
    pub cache_ram_gb: Option<u32>,
    /// RAM that must stay available, beyond the engine's own `memory_mb`, before ComfyUI is started cold, in MB. A cold load
    /// pulls the models into RAM, and paging under the desktop is what makes it stutter.
    #[serde(default = "default_media_ram_floor")]
    pub ram_floor_mb: u64,
    /// Seconds a finished job's files are kept before they are deleted.
    #[serde(default = "default_media_keep")]
    pub keep_results_secs: u64,
    #[serde(flatten)]
    pub sources: SourceConfig,
}

/// Source request and cache limits live in `[media]` alongside the engine settings.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SourceConfig {
    pub trending_cache_ttl_secs: u64,
    pub search_cache_ttl_secs: u64,
    pub search_floor_downloads: u64,
    pub search_floor_likes: u64,
    pub source_cache_ttl_secs: u64,
    pub source_cache_ttl_ceiling_secs: u64,
    pub source_relation_limit: usize,
    pub source_search_limit: usize,
    pub source_concurrency: usize,
    pub source_retries: u32,
    pub source_backoff_ms: u64,
    pub source_backoff_ceiling_ms: u64,
    pub source_timeout_secs: u64,
    pub source_max_response_bytes: usize,
    pub profile_card_chars: usize,
    pub civitai_token_env: String,
    pub civitai_env_file: Option<PathBuf>,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            trending_cache_ttl_secs: 900,
            search_cache_ttl_secs: 900,
            search_floor_downloads: 50,
            search_floor_likes: 5,
            source_cache_ttl_secs: 6 * 3600,
            source_cache_ttl_ceiling_secs: 24 * 3600,
            source_relation_limit: 20,
            source_search_limit: 20,
            source_concurrency: 2,
            source_retries: 2,
            source_backoff_ms: 1000,
            source_backoff_ceiling_ms: 30000,
            source_timeout_secs: 30,
            source_max_response_bytes: 16 * 1024 * 1024,
            profile_card_chars: 60_000,
            civitai_token_env: "CIVITAI_API_TOKEN".into(),
            civitai_env_file: None,
        }
    }
}

pub const MEDIA_ENGINE_ID: &str = "comfyui";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SampleBlur {
    Always,
    #[default]
    Ask,
    Off,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SamplesConfig {
    pub blur: SampleBlur,
    pub mature_threshold: u32,
    pub allowed_hosts: Vec<String>,
    pub max_file_bytes: u64,
    pub max_cache_bytes: u64,
    pub default_prompt: String,
}

impl Default for SamplesConfig {
    fn default() -> Self {
        Self {
            blur: SampleBlur::Ask,
            mature_threshold: 4,
            allowed_hosts: ["huggingface.co", "cdn-lfs.huggingface.co", "cdn-lfs-us-1.huggingface.co", "cdn-lfs-eu-1.huggingface.co", "cdn-lfs.hf.co", "cdn-lfs-us-1.hf.co", "cdn-lfs-eu-1.hf.co", "civitai.com", "image.civitai.com"].map(String::from).into(),
            max_file_bytes: 100 * 1024 * 1024,
            max_cache_bytes: 2 * 1024 * 1024 * 1024,
            default_prompt: "A ceramic teapot on a wooden table beside a window, soft daylight, a quiet garden outside.".into(),
        }
    }
}

impl SamplesConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.max_file_bytes == 0 || self.max_file_bytes > 512 * 1024 * 1024 {
            return Err(ConfigError::Invalid("media.samples.max_file_bytes must be from 1 to 536870912".into()));
        }
        if self.max_cache_bytes < self.max_file_bytes || self.max_cache_bytes > 20 * 1024 * 1024 * 1024 {
            return Err(ConfigError::Invalid("media.samples.max_cache_bytes must cover one file and be at most 21474836480".into()));
        }
        if self.mature_threshold == 0 || self.mature_threshold > 32 {
            return Err(ConfigError::Invalid("media.samples.mature_threshold must be from 1 to 32".into()));
        }
        if self.default_prompt.trim().is_empty() || self.default_prompt.chars().count() > 4000 {
            return Err(ConfigError::Invalid("media.samples.default_prompt must contain from 1 to 4000 characters".into()));
        }
        Ok(())
    }
}

/// How ComfyUI is started. Both keep dynamic VRAM on; they differ in how much of the card and of RAM the engine leaves to
/// the desktop. The flags are fixed when the process starts, so a change of mode means a restart between jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaMode {
    /// A person is at the machine: a video memory reserve and a RAM cap.
    Gentle,
    /// The machine is quiet, or a person is waiting on the job: ComfyUI's own defaults, the whole card.
    Full,
}

impl MediaConfig {
    fn python_path(&self) -> PathBuf {
        match &self.python {
            Some(p) => p.clone(),
            None if cfg!(windows) => self.comfyui_dir.join("venv").join("Scripts").join("python.exe"),
            None => self.comfyui_dir.join("venv").join("bin").join("python"),
        }
    }

    /// Where to look for the model files a job names: `model_dirs`, then every `base_path` in the model-paths file (the one
    /// configured, or the `extra_model_paths.yaml` ComfyUI reads from its own folder), so provenance works without listing
    /// folders twice. A relative `base_path` is taken from the file's own folder, as ComfyUI does.
    pub fn model_search_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = self.model_dirs.clone();
        let yaml = self.model_paths.clone().unwrap_or_else(|| self.comfyui_dir.join("extra_model_paths.yaml"));
        if let Ok(text) = std::fs::read_to_string(&yaml) {
            let home = yaml.parent().unwrap_or(Path::new("."));
            for line in text.lines() {
                let Some(value) = line.trim().strip_prefix("base_path:") else { continue };
                let value = value.trim().trim_matches(['"', '\'']);
                if !value.is_empty() {
                    let path = PathBuf::from(value);
                    dirs.push(if path.is_absolute() { path } else { home.join(path) });
                }
            }
        }
        dirs
    }

    /// The folders ComfyUI is pointed at for its own files, under Cogitator's data folder. ComfyUI refuses to start when
    /// `--user-directory` does not exist, so whoever starts the engine creates these first.
    pub fn work_dirs(data_dir: &Path) -> [PathBuf; 4] {
        let work = data_dir.join("media").join("comfyui");
        ["output", "input", "temp", "user"].map(|d| work.join(d))
    }

    /// The engine entry the manager supervises. The memory ledger and the idle sweep treat it like any other engine; it is not
    /// gated, because the resource states (not the gate) decide how a media job shares the machine with the person at the desk.
    pub fn engine(&self, data_dir: &Path, mode: MediaMode) -> EngineConfig {
        let [output, input, temp, user] = Self::work_dirs(data_dir);
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let mut args: Vec<String> = ["main.py", "--port", "${PORT}", "--listen", "127.0.0.1", "--disable-auto-launch", "--use-pytorch-cross-attention"]
            .map(String::from)
            .into();
        for (flag, dir) in [("--output-directory", &output), ("--input-directory", &input), ("--temp-directory", &temp), ("--user-directory", &user)] {
            args.extend([flag.to_string(), path(dir)]);
        }
        if let Some(yaml) = &self.model_paths {
            args.extend(["--extra-model-paths-config".to_string(), path(yaml)]);
        }
        if mode == MediaMode::Gentle {
            if let Some(gb) = self.reserve_vram_gb {
                args.extend(["--reserve-vram".to_string(), gb.to_string()]);
            }
            if let Some(gb) = self.cache_ram_gb {
                args.extend(["--cache-ram".to_string(), gb.to_string()]);
            }
        }
        EngineConfig {
            id: MEDIA_ENGINE_ID.into(),
            command: self.python_path(),
            args,
            port: self.port,
            memory_mb: self.memory_mb,
            priority: self.priority,
            idle_ttl_secs: self.idle_ttl_secs,
            health_path: "/system_stats".into(),
            startup_timeout_secs: self.startup_timeout_secs,
            cwd: Some(self.comfyui_dir.clone()),
            env: [("PYTHONIOENCODING".to_string(), "utf-8".to_string())].into(),
            env_files: Vec::new(),
            resident: false,
            pinned: false,
            warm: false,
            serves: Vec::new(),
            backups: Vec::new(),
            upstream_model: None,
            passthrough: false,
            elastic: false,
            stays_up: false,
            status_path: None,
            stuck_busy_secs: None,
            body_defaults: Default::default(),
            rejects: Vec::new(),
            uses: vec!["image".into(), "video".into()],
            strengths: None,
            limits: None,
            gated: false,
        }
    }
}

/// What a stable-diffusion.cpp model makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SdKind {
    #[default]
    Image,
    Video,
}

/// Image and video models served by stable-diffusion.cpp. Each model is its own `sd-server` process (the server holds one
/// loaded model, and a process per model lets the manager's ledger, idle sweep and preemption treat it like any other engine),
/// started on demand on 127.0.0.1 with the arguments that load its files.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SdConfig {
    /// The `sd-server` binary.
    pub command: PathBuf,
    /// The first port given to a model that names none; the rest follow in order.
    #[serde(default = "default_sd_port_base")]
    pub port_base: u16,
    /// Seconds a finished job's files are kept before they are deleted, when there is no `[media]` section to say.
    #[serde(default = "default_media_keep")]
    pub keep_results_secs: u64,
    #[serde(default)]
    pub models: Vec<SdModel>,
}

/// One model: the arguments that load it, and how much of the machine it takes.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SdModel {
    /// The name a job asks for (`"model": "moss-image"`). The engine is `sd-<name>`.
    pub name: String,
    #[serde(default)]
    pub kind: SdKind,
    /// The model files and its fixed settings (`--diffusion-model`, `--llm`, `--vae`, `--cfg-scale`, `--offload-to-cpu`).
    /// The listen address and port are added by Cogitator.
    #[serde(default)]
    pub args: Vec<String>,
    /// What the model counts for on the memory ledger while loaded, in MB.
    pub memory_mb: u64,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_sd_idle")]
    pub idle_ttl_secs: u64,
    #[serde(default = "default_sd_startup")]
    pub startup_timeout_secs: u64,
    /// Subject to the `[gate]`: loads only while the person is away, no game runs, and video memory is free.
    #[serde(default)]
    pub gated: bool,
    /// Sampling steps when a job names none.
    #[serde(default)]
    pub steps: Option<u32>,
    /// Guidance scale (`txt_cfg`) sent with each job; unset, the server's own value for the loaded model applies.
    #[serde(default)]
    pub cfg: Option<f32>,
    /// Sampler name sent with each job; unset, the server's default applies.
    #[serde(default)]
    pub sampler: Option<String>,
    /// Custom noise schedule (`custom_sigmas`); a model's shipped schedule can require fixed sampling steps.
    #[serde(default)]
    pub sigmas: Option<Vec<f32>>,
    /// Scheduler name; unset, the server's default applies.
    #[serde(default)]
    pub scheduler: Option<String>,
    /// Whether this image model accepts reference images for edit jobs (`[[sd.models]] edit = true).
    #[serde(default)]
    pub edit: bool,
    /// Frames and frame rate for a video model when a job names none.
    #[serde(default)]
    pub frames: Option<u32>,
    #[serde(default)]
    pub fps: Option<u32>,
}

impl SdConfig {
    pub fn model(&self, name: &str) -> Option<&SdModel> {
        self.models.iter().find(|m| m.name == name)
    }

    /// The manager engine for each model, in the order listed.
    pub fn engines(&self) -> Vec<EngineConfig> {
        let mut next = self.port_base;
        self.models
            .iter()
            .map(|m| {
                let port = m.port.unwrap_or_else(|| {
                    let p = next;
                    next += 1;
                    p
                });
                m.engine(&self.command, port)
            })
            .collect()
    }
}

impl SdModel {
    pub fn engine_id(&self) -> String {
        format!("sd-{}", self.name)
    }

    fn engine(&self, command: &Path, port: u16) -> EngineConfig {
        let mut args: Vec<String> = ["--listen-ip", "127.0.0.1", "--listen-port", "${PORT}"].map(String::from).into();
        args.extend(self.args.iter().cloned());
        EngineConfig {
            id: self.engine_id(),
            command: command.to_path_buf(),
            args,
            port,
            memory_mb: self.memory_mb,
            priority: self.priority,
            idle_ttl_secs: self.idle_ttl_secs,
            health_path: "/sdcpp/v1/capabilities".into(),
            startup_timeout_secs: self.startup_timeout_secs,
            // The shared libraries sit beside the binary; a process started from elsewhere finds them there.
            cwd: command.parent().map(Path::to_path_buf),
            env: Default::default(),
            env_files: Vec::new(),
            resident: false,
            pinned: false,
            warm: false,
            serves: Vec::new(),
            backups: Vec::new(),
            upstream_model: None,
            passthrough: false,
            elastic: false,
            stays_up: false,
            status_path: None,
            stuck_busy_secs: None,
            body_defaults: Default::default(),
            rejects: Vec::new(),
            uses: Vec::new(),
            strengths: None,
            limits: None,
            gated: self.gated,
        }
    }
}

fn default_sd_port_base() -> u16 {
    18400
}
fn default_sd_idle() -> u64 {
    600
}
fn default_sd_startup() -> u64 {
    300
}

fn default_media_port() -> u16 {
    18188
}
fn default_gentle_reserve() -> Option<f32> {
    Some(2.0)
}
fn default_media_ram_floor() -> u64 {
    4096
}
fn default_media_memory() -> u64 {
    9000
}
fn default_media_idle() -> u64 {
    1800
}
fn default_media_startup() -> u64 {
    180
}
fn default_media_keep() -> u64 {
    7 * 24 * 3600
}

/// Limits for memory leases.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct LeaseConfig {
    /// Seconds a memory lease lasts when the requesting program sets no time limit.
    pub default_ttl_secs: u64,
    /// The longest a lease can be held, including renewals.
    pub max_hold_secs: u64,
    /// The longest a request may have Cogitator keep trying to free the memory.
    pub max_wait_secs: u64,
    /// The wait between the end of a lease and reloading the engines it unloaded.
    pub restore_delay_secs: u64,
}

impl Default for LeaseConfig {
    fn default() -> Self {
        Self { default_ttl_secs: 600, max_hold_secs: 4 * 3600, max_wait_secs: 600, restore_delay_secs: 30 }
    }
}

/// The load gate for a desktop GPU: a gated engine loads only while the person is away, no game is running, and enough
/// video memory is free. Background (low-class) callers wait for the person to be away; everyone waits for a game and for memory.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GateConfig {
    /// Seconds without keyboard or mouse input before background work may load a gated engine.
    #[serde(default = "default_gate_idle")]
    pub idle_secs: u64,
    /// Video memory that must stay free after a gated engine loads, in MB, for the desktop and anything else running.
    /// Zero (the default) means one sixteenth of the card's total memory, so every machine keeps the same share; a value
    /// above zero replaces that share.
    #[serde(default = "default_gate_headroom")]
    pub vram_headroom_mb: u64,
    /// Executable names (matched without regard to case) that close the gate to every caller and unload idle gated engines while they run.
    #[serde(default)]
    pub games: Vec<String>,
    /// Seconds a game keeps the gate shut after the last sighting of it. A launcher can run several processes in turn
    /// (Steam shows a game, loses it between launch steps, then shows it again), so a gap shorter than this is not an
    /// exit, and the engine does not reload into a game that is still starting. 0 turns the hold-off off.
    #[serde(default = "default_game_holdoff")]
    pub game_holdoff_secs: u64,
    /// Show a desktop notice when the person returns while a gated engine is still loaded.
    #[serde(default = "default_true")]
    pub notify: bool,
    /// Servers outside Cogitator that keep models in video memory, such as a Laya server. Before a load is refused for
    /// lack of video memory, each URL gets an empty POST that asks it to unload now (it loads again on its next
    /// request), and the gate looks again. A server that is down or answers an error is skipped.
    #[serde(default)]
    pub yield_urls: Vec<String>,
    #[serde(default = "default_true")]
    pub pressure_shed: bool,
    #[serde(default = "default_pressure_hold")]
    pub pressure_hold_secs: u64,
    #[serde(default = "default_pressure_clear")]
    pub pressure_clear_secs: u64,
    #[serde(default)]
    pub pressure_drain_secs: u64,
    /// Memory in MB the system must still be able to commit for an engine to load. 0 turns the check off. Only
    /// platforms that report commit are checked.
    #[serde(default = "default_commit_floor")]
    pub commit_floor_mb: u64,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self {
            idle_secs: default_gate_idle(),
            vram_headroom_mb: default_gate_headroom(),
            games: Vec::new(),
            game_holdoff_secs: default_game_holdoff(),
            notify: true,
            yield_urls: Vec::new(),
            pressure_shed: true,
            pressure_hold_secs: default_pressure_hold(),
            pressure_clear_secs: default_pressure_clear(),
            pressure_drain_secs: 0,
            commit_floor_mb: default_commit_floor(),
        }
    }
}

fn default_commit_floor() -> u64 {
    2048
}

fn default_pressure_hold() -> u64 {
    10
}

fn default_pressure_clear() -> u64 {
    30
}

fn default_gate_idle() -> u64 {
    300
}

fn default_game_holdoff() -> u64 {
    120
}

fn default_gate_headroom() -> u64 {
    0
}

impl GateConfig {
    /// The video memory to keep free, in MB: the configured value, or one sixteenth of the card's `total_mb` when none is set.
    pub fn headroom_mb(&self, total_mb: Option<u64>) -> u64 {
        if self.vram_headroom_mb > 0 { self.vram_headroom_mb } else { total_mb.map_or(0, |t| t / 16) }
    }
}

fn default_true() -> bool {
    true
}

/// An engine recipe. `${PORT}` and `${MODEL}` are replaced in `args`; `${MMPROJ_ARGS}` becomes
/// `--mmproj <file>` when the catalog entry has a projector file and nothing otherwise.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RegisterTemplate {
    pub command: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_idle")]
    pub idle_ttl_secs: u64,
    #[serde(default = "default_health_path")]
    pub health_path: String,
    #[serde(default = "default_startup")]
    pub startup_timeout_secs: u64,
    /// Engines registered from this template are subject to the load gate.
    #[serde(default)]
    pub gated: bool,
}

/// Another Cogitator on the network. The key needs `infer` scope, and `manage` as well to show the peer's ledger.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PeerConfig {
    pub name: String,
    /// Base address of the peer's gateway, for example `http://192.0.2.154:8470`. Leave it out when `urls` lists the addresses.
    #[serde(default)]
    pub url: String,
    /// More addresses for the same peer, tried in order after `url`. The first one that answers is used, so a machine with two
    /// network links stays reachable when the preferred one is down, and the preferred one is used again as soon as it answers.
    #[serde(default)]
    pub urls: Vec<String>,
    /// The key this host presents to the peer. Prefer `key_file`, so the secret stays out of the config.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub key_file: Option<PathBuf>,
}

impl PeerConfig {
    /// Every address to try, in order: `url` when set, then `urls`.
    pub fn addresses(&self) -> Vec<String> {
        self.url.split_whitespace().chain(self.urls.iter().map(String::as_str)).map(|u| u.trim_end_matches('/').to_string()).collect()
    }
}

/// Whether a role may be served by a model other than the first in its chain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Degrade {
    /// A weaker model may answer when the first cannot (the response says it did).
    #[default]
    Ok,
    /// Only the first model, on any host that has it, may answer; otherwise the request fails.
    Refuse,
}

/// A name clients use instead of a model: the first model in the chain that can serve the request wins.
/// A member is a local model id, or `model@peer` for a model on another machine.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RoleConfig {
    pub name: String,
    pub chain: Vec<String>,
    #[serde(default)]
    pub degrade: Degrade,
    /// Send each request to the member with the fewest requests in flight instead of always trying the first.
    /// Ties keep the order of the chain, so the first member still wins when everything is idle.
    /// Embedding requests use recent latency and split arrays of at least eight strings across matching fingerprints.
    #[serde(default)]
    pub spread: bool,
    /// A chunk must finish within this limit so another member can retry stalled work.
    #[serde(default = "default_spread_timeout")]
    pub spread_timeout_secs: u64,
    /// Catalog metadata without a weights hash is comparable only with explicit trust.
    #[serde(default)]
    pub trust_unhashed: bool,
    /// Request fields filled in when a request names this role and leaves them out. A field the caller sends is kept,
    /// and these are applied before the engine's own `body_defaults`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub body_defaults: std::collections::BTreeMap<String, serde_json::Value>,
}

fn default_spread_timeout() -> u64 {
    120
}

/// Splits a chain member into its model and the peer it lives on, if any.
pub fn split_member(member: &str) -> (&str, Option<&str>) {
    match member.rsplit_once('@') {
        Some((model, peer)) if !model.is_empty() && !peer.is_empty() => (model, Some(peer)),
        _ => (member, None),
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LedgerConfig {
    pub total_mb: u64,
    pub floor_mb: u64,
    /// `[ledger].preempt_drain_secs` gives automated requests time to finish before an interactive load cuts them. The default is 20 seconds; 0 cuts immediately. Victims reload only on demand.
    #[serde(default = "default_preempt_drain")]
    pub preempt_drain_secs: u64,
    /// `[ledger].cap_percent` keeps loaded models under this share of `total_mb`, so a busy machine never sits at the edge.
    /// The budget is the smaller of this cap and `total_mb - floor_mb`; unset, only the floor applies.
    #[serde(default)]
    pub cap_percent: Option<u8>,
    /// `[ledger].warm` names the models kept loaded while nothing needs the memory, including ones registered after an
    /// install, which have no `[[engines]]` entry to carry `warm = true`.
    #[serde(default)]
    pub warm: Vec<String>,
}

fn default_preempt_drain() -> u64 {
    20
}

impl Default for LedgerConfig {
    fn default() -> Self {
        Self { total_mb: 8192, floor_mb: 1024, preempt_drain_secs: default_preempt_drain(), cap_percent: None, warm: Vec::new() }
    }
}

impl LedgerConfig {
    pub fn budget_mb(&self) -> u64 {
        let after_floor = self.total_mb.saturating_sub(self.floor_mb);
        match self.cap_percent {
            Some(pct) => after_floor.min(self.total_mb * u64::from(pct.min(100)) / 100),
            None => after_floor,
        }
    }
}

/// One served model and the local process that serves it. `${PORT}` in args is replaced at spawn.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EngineConfig {
    pub id: String,
    pub command: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    pub port: u16,
    pub memory_mb: u64,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_idle")]
    pub idle_ttl_secs: u64,
    #[serde(default = "default_health_path")]
    pub health_path: String,
    #[serde(default = "default_startup")]
    pub startup_timeout_secs: u64,
    /// Working folder for the process; a Python app that finds its files beside itself needs this.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Extra environment for the process. `${PORT}` in a value is replaced like it is in `args`.
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    /// KEY=VALUE files read in order into the process environment before `env` (so `env` wins; later files beat earlier
    /// ones; `#` lines and missing files are skipped). It lets a service keep its settings, secrets included, in its own
    /// file while Cogitator launches it directly, with no shell between the service and Cogitator's job.
    #[serde(default)]
    pub env_files: Vec<PathBuf>,
    /// An always-on service rather than a model that loads on demand: it starts with Cogitator, is never
    /// idled out or swept up by a manual yield, and is started again when it dies. It still counts on the ledger.
    #[serde(default)]
    pub resident: bool,
    /// Pressure shedding leaves this engine loaded even when other programs need memory.
    #[serde(default)]
    pub pinned: bool,
    /// Kept loaded while the memory is not needed: an idle warm model never idles out, any newcomer that is not a
    /// background caller may evict it whatever its priority, and Cogitator loads it again once the memory is free.
    #[serde(default)]
    pub warm: bool,
    /// Other model names this engine answers to. A trailing `*` matches a prefix, so `laya:*` routes every
    /// adapter name to one Laya server.
    #[serde(default)]
    pub serves: Vec<String>,
    /// Peer models keep direct requests moving when this engine cannot serve them. Role chains stay explicit.
    #[serde(default)]
    pub backups: Vec<String>,
    /// The model name the engine's own API expects, sent in place of the name the client asked for (Apple's `fm serve`
    /// only knows `system`, for example). Unset, the body goes through untouched.
    #[serde(default)]
    pub upstream_model: Option<String>,
    /// Lets clients reach this engine's own paths at `/v1/cogitator/app/<id>/<path>`, for services whose
    /// API has no `model` field (a classifier, for example). Off by default, so a model engine's raw
    /// endpoints are never exposed.
    #[serde(default)]
    pub passthrough: bool,
    /// A guest on a shared device: always on like `resident`, but it counts as zero on the memory ledger because it
    /// gives the device back on its own when something else needs it (Laya's load gate on a GPU). Implies `resident`.
    #[serde(default)]
    pub elastic: bool,
    /// For an elastic engine: keep it running through a game or a pause instead of stopping it. Its own load gate then
    /// steps aside and hands requests to other servers, so the engine's port keeps answering. Use it for an engine whose
    /// port other tools depend on and which can forward requests when it is busy (Laya).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays_up: bool,
    /// For an elastic engine: a GET path whose JSON answer says whether it has stepped aside (`busy` true or `ready` false).
    #[serde(default)]
    pub status_path: Option<String>,
    /// Seconds an elastic engine may report busy on an open gate before restarting (default 180, 0 disables it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck_busy_secs: Option<u64>,
    /// JSON fields added to a request body when the client did not send them. Apple's `fm serve` streams unless told not to,
    /// so `body_defaults = { stream = false }` gives it the OpenAI default of a single JSON answer.
    #[serde(default)]
    pub body_defaults: std::collections::BTreeMap<String, serde_json::Value>,
    /// Request body fields this engine cannot serve. A chain skips the engine for a request that carries one, so the
    /// request goes to a member that can answer it. Apple's `fm serve` cannot do `response_format`, for example, and
    /// `rejects = ["response_format"]` keeps a structured-output request off it.
    #[serde(default)]
    pub rejects: Vec<String>,
    /// What this model is for, as plain lowercase names such as `summarize`, `describe`, `embed`, `transcribe`,
    /// `classify`, `extract`, `chat`, or `code`. Another tool reads them from `/api/v1/catalog` to decide which model fits
    /// a task. Left empty, the catalog gives the defaults for the engine's kind.
    #[serde(default)]
    pub uses: Vec<String>,
    /// One line on what this model does well.
    #[serde(default)]
    pub strengths: Option<String>,
    /// One line on what it does badly or cannot do.
    #[serde(default)]
    pub limits: Option<String>,
    /// Subject to the `[gate]`: loads only while the person is away, no game runs, and video memory is free.
    #[serde(default)]
    pub gated: bool,
}

/// The longest a `strengths` or `limits` line may be.
const DESCRIPTION_MAX: usize = 200;

impl EngineConfig {
    /// Checks the `uses`, `strengths`, and `limits` an engine declares.
    pub fn validate_description(&self) -> Result<(), ConfigError> {
        if self.uses.len() > 16 {
            return Err(ConfigError::Invalid(format!("engine {} lists more than 16 uses", self.id)));
        }
        for u in &self.uses {
            let ok = !u.is_empty() && u.len() <= 32 && u.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
            if !ok {
                return Err(ConfigError::Invalid(format!("engine {} has the use {u:?}; a use is 1 to 32 lowercase letters, digits, - or _", self.id)));
            }
        }
        for (name, line) in [("strengths", &self.strengths), ("limits", &self.limits)] {
            if let Some(text) = line
                && (text.chars().count() > DESCRIPTION_MAX || text.contains(['\n', '\r']))
            {
                return Err(ConfigError::Invalid(format!("engine {} has {name} longer than {DESCRIPTION_MAX} characters or over more than one line", self.id)));
            }
        }
        Ok(())
    }

    /// What this engine counts for on the memory ledger: an elastic one counts for nothing.
    pub fn ledger_mb(&self) -> u64 {
        if self.elastic { 0 } else { self.memory_mb }
    }

    pub fn cpu_only(&self) -> bool {
        self.args.windows(2).any(|args| {
            (matches!(args[0].as_str(), "-ngl" | "--gpu-layers" | "--n-gpu-layers") && args[1] == "0")
                || (args[0] == "--device" && args[1].eq_ignore_ascii_case("cpu"))
        }) || self.args.iter().any(|arg| matches!(arg.as_str(), "--gpu-layers=0" | "--n-gpu-layers=0" | "--device=cpu"))
    }

    /// True when this engine answers to `name`, by an exact entry in `serves` or a `prefix*` entry.
    pub fn serves_name(&self, name: &str) -> bool {
        self.serves.iter().any(|s| match s.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => s == name,
        })
    }
}

fn default_listen() -> String {
    "127.0.0.1:8470".into()
}
fn default_port_base() -> u16 {
    18200
}
fn default_priority() -> u8 {
    1
}
fn default_idle() -> u64 {
    600
}
fn default_health_path() -> String {
    "/health".into()
}
fn default_startup() -> u64 {
    120
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config: {0}")]
    Read(#[from] std::io::Error),
    #[error("invalid config: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid config: {0}")]
    Invalid(String),
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path)?;
        let mut cfg: Config = toml::from_str(&text)?;
        cfg.add_media_engine();
        cfg.add_sd_engines();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Puts the `[media]` ComfyUI engine among the engines, unless the file already declares one by that id.
    pub fn add_media_engine(&mut self) {
        if let Some(media) = &self.media
            && !self.engines.iter().any(|e| e.id == MEDIA_ENGINE_ID)
        {
            // Registered as Full; the queue swaps in the Gentle flags before a cold start when a person is at the machine.
            self.engines.push(media.engine(&self.data_dir, MediaMode::Full));
        }
    }

    /// Puts each `[sd]` model among the engines, unless the file already declares one by that id.
    pub fn add_sd_engines(&mut self) {
        let Some(sd) = &self.sd else { return };
        for engine in sd.engines() {
            if !self.engines.iter().any(|e| e.id == engine.id) {
                self.engines.push(engine);
            }
        }
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if let Some(access) = &self.access {
            let tags = access.aud.tags();
            if tags.is_empty() {
                return Err(ConfigError::Invalid("access.aud must contain at least one audience tag".into()));
            }
            if tags.iter().any(|tag| tag.trim().is_empty()) {
                return Err(ConfigError::Invalid("access.aud must not contain blank audience tags".into()));
            }
        }
        if let Some(media) = &self.media {
            media.samples.validate()?;
        }
        if let Some(sd) = &self.sd {
            let mut names = std::collections::HashSet::new();
            for m in &sd.models {
                if m.name.trim().is_empty() || m.name.contains(['/', '\\', ':', ' ']) {
                    return Err(ConfigError::Invalid(format!("sd model name {:?} is not usable", m.name)));
                }
                if !names.insert(m.name.as_str()) {
                    return Err(ConfigError::Invalid(format!("duplicate sd model {}", m.name)));
                }
                if m.sigmas.as_ref().is_some_and(|values| !(2..=1001).contains(&values.len()) || values.iter().any(|v| !v.is_finite() || *v < 0.0)) {
                    return Err(ConfigError::Invalid(format!("sd model {} sigmas must contain 2 to 1001 finite non-negative values", m.name)));
                }
            }
        }
        let mut ids = std::collections::HashSet::new();
        let mut ports = std::collections::HashSet::new();
        for e in &self.engines {
            if e.id.trim().is_empty() {
                return Err(ConfigError::Invalid("engine id is empty".into()));
            }
            if !ids.insert(e.id.as_str()) {
                return Err(ConfigError::Invalid(format!("duplicate engine id {}", e.id)));
            }
            if !ports.insert(e.port) {
                return Err(ConfigError::Invalid(format!("duplicate engine port {}", e.port)));
            }
            e.validate_description()?;
            if e.ledger_mb() > self.ledger.budget_mb() {
                return Err(ConfigError::Invalid(format!(
                    "engine {} needs {} MB but the ledger budget is {} MB",
                    e.id,
                    e.memory_mb,
                    self.ledger.budget_mb()
                )));
            }
        }
        let mut peer_names = std::collections::HashSet::new();
        for p in &self.peers {
            if p.name.trim().is_empty() || p.name.contains('@') {
                return Err(ConfigError::Invalid(format!("peer name {:?} is not usable", p.name)));
            }
            if !peer_names.insert(p.name.as_str()) {
                return Err(ConfigError::Invalid(format!("duplicate peer {}", p.name)));
            }
            if Some(p.name.as_str()) == self.name.as_deref() {
                return Err(ConfigError::Invalid(format!("peer {} has this machine's own name", p.name)));
            }
            let addresses = p.addresses();
            if addresses.is_empty() || !addresses.iter().all(|u| u.starts_with("http://") || u.starts_with("https://")) {
                return Err(ConfigError::Invalid(format!("peer {} needs an http or https url, and every entry in urls must be one", p.name)));
            }
            if p.key.is_some() && p.key_file.is_some() {
                return Err(ConfigError::Invalid(format!("peer {} sets both key and key_file", p.name)));
            }
        }
        let local_name = self.name.clone().or_else(|| std::env::var("COMPUTERNAME").ok()).or_else(|| std::env::var("HOSTNAME").ok()).unwrap_or_else(|| "cogitator".into());
        for e in &self.engines {
            for backup in &e.backups {
                let (model, peer) = split_member(backup);
                let Some(peer) = peer.filter(|_| !model.contains('@') && !model.trim().is_empty()) else {
                    return Err(ConfigError::Invalid(format!("engine {} backup {backup:?} must be model@peer with exactly one peer", e.id)));
                };
                if peer == local_name {
                    return Err(ConfigError::Invalid(format!("engine {} backup {backup} names the local node; backups must use another device", e.id)));
                }
                if !peer_names.contains(peer) {
                    return Err(ConfigError::Invalid(format!("engine {} backup {backup} names unknown peer {peer}", e.id)));
                }
            }
        }
        let catalog = crate::catalog::Catalog::bundled();
        let mut names = std::collections::HashSet::new();
        for r in &self.roles {
            if !(1..=3600).contains(&r.spread_timeout_secs) {
                return Err(ConfigError::Invalid(format!("role {} spread_timeout_secs must be between 1 and 3600", r.name)));
            }
            if r.name.trim().is_empty() || r.chain.is_empty() {
                return Err(ConfigError::Invalid("a role needs a name and at least one model".into()));
            }
            if r.name.contains('@') {
                return Err(ConfigError::Invalid(format!("role name {} may not contain @", r.name)));
            }
            // A role may share its name with an engine only when its chain names that engine, so the engine is not shadowed.
            if (ids.contains(r.name.as_str()) && !r.chain.contains(&r.name)) || !names.insert(r.name.as_str()) {
                return Err(ConfigError::Invalid(format!("role name {} is already used", r.name)));
            }
            for m in &r.chain {
                if let (model, Some(peer)) = split_member(m) {
                    if !peer_names.contains(peer) || model.contains('@') {
                        return Err(ConfigError::Invalid(format!("role {} names {m}, but there is no peer {peer}", r.name)));
                    }
                    continue;
                }
                // A catalog model with a registration template becomes an engine once installed, so a role may name it before then.
                let registrable = catalog.models.iter().any(|c| c.id == *m && self.register.contains_key(&c.kind));
                if !ids.contains(m.as_str()) && !registrable {
                    return Err(ConfigError::Invalid(format!("role {} names unknown model {m}", r.name)));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_ledger_section_reads_warm_names_and_a_cap() {
        let l: LedgerConfig = toml::from_str("total_mb = 16303
floor_mb = 1536
cap_percent = 90
warm = [\"humanizer\", \"gemma-4-12b\"]
").unwrap();
        assert_eq!(l.warm, vec!["humanizer".to_string(), "gemma-4-12b".to_string()]);
        assert_eq!(l.cap_percent, Some(90));
        assert!(toml::from_str::<LedgerConfig>("total_mb = 1
floor_mb = 0
").unwrap().warm.is_empty());
    }

    #[test]
    fn the_cap_percent_lowers_the_budget_but_never_raises_it() {
        let mut l = LedgerConfig { total_mb: 16_303, floor_mb: 1_536, ..Default::default() };
        assert_eq!(l.budget_mb(), 14_767);
        l.cap_percent = Some(90);
        assert_eq!(l.budget_mb(), 14_672, "90 percent of 16303 is below the floor-based budget");
        l.cap_percent = Some(99);
        assert_eq!(l.budget_mb(), 14_767, "a cap above the floor changes nothing");
        l.cap_percent = Some(200);
        assert_eq!(l.budget_mb(), 14_767);
    }

    use super::*;

    fn engine_with(extra: &str) -> EngineConfig {
        let text = format!("id = \"e\"
command = \"x\"
port = 9000
memory_mb = 100
{extra}");
        toml::from_str(&text).expect("test engine parses")
    }

    #[test]
    fn engine_backups_default_empty_and_accept_peer_model_names() {
        assert!(engine_with("").backups.is_empty());
        let mut cfg: Config = toml::from_str(&format!("data_dir = \"d\"\nname = \"alpha\"\n{BRAVO}")).unwrap();
        let e = engine_with("backups = [\"e@bravo\", \"smaller@bravo\", \"smallest@bravo\"]");
        assert_eq!(e.backups, vec!["e@bravo", "smaller@bravo", "smallest@bravo"]);
        cfg.engines.push(e);
        assert!(cfg.validate().is_ok(), "more than two backups are accepted");
    }

    #[test]
    fn engine_stuck_busy_interval_is_optional_and_accepts_zero() {
        assert_eq!(engine_with("").stuck_busy_secs, None);
        assert_eq!(engine_with("stuck_busy_secs = 0").stuck_busy_secs, Some(0));
        assert_eq!(engine_with("stuck_busy_secs = 7").stuck_busy_secs, Some(7));
    }

    #[test]
    fn engine_backups_reject_unknown_peers_local_nodes_and_nested_hops() {
        let mut cfg: Config = toml::from_str(&format!("data_dir = \"d\"\nname = \"alpha\"\n{BRAVO}")).unwrap();
        cfg.engines.push(engine_with(""));
        for (member, message) in [("e@missing", "unknown peer missing"), ("e@alpha", "local node"), ("e", "model@peer"), ("e@", "model@peer"), ("@bravo", "model@peer"), ("e@alpha@bravo", "exactly one peer")] {
            cfg.engines[0].backups = vec![member.into()];
            let error = cfg.validate().unwrap_err().to_string();
            assert!(error.contains(message), "{member}: {error}");
        }
    }

    #[test]
    fn spread_timeout_defaults_to_120_and_validates_its_bounds() {
        let mut cfg: Config = toml::from_str(&format!("data_dir = \"d\"\n{BRAVO}\n[[roles]]\nname = \"embed\"\nchain = [\"vectors@bravo\"]\nspread = true\n")).unwrap();
        assert_eq!(cfg.roles[0].spread_timeout_secs, 120);
        assert!(!cfg.roles[0].trust_unhashed);
        for seconds in [1, 120, 3600] {
            cfg.roles[0].spread_timeout_secs = seconds;
            cfg.validate().unwrap();
        }
        for seconds in [0, 3601, u64::MAX] {
            cfg.roles[0].spread_timeout_secs = seconds;
            assert!(cfg.validate().unwrap_err().to_string().contains("spread_timeout_secs must be between 1 and 3600"));
        }
        let role: RoleConfig = toml::from_str("name = 'embed'\nchain = ['vectors@bravo']\nspread_timeout_secs = 7\ntrust_unhashed = true").unwrap();
        assert_eq!(role.spread_timeout_secs, 7);
        assert!(role.trust_unhashed);
    }

    #[test]
    fn pressure_settings_default_on_and_accept_overrides() {
        let defaults: GateConfig = toml::from_str("").unwrap();
        assert!(defaults.pressure_shed);
        assert_eq!(defaults.pressure_hold_secs, 10);
        assert_eq!(defaults.pressure_clear_secs, 30);
        assert_eq!(defaults.pressure_drain_secs, 0);
        let custom: GateConfig = toml::from_str("pressure_shed = false\npressure_hold_secs = 2\npressure_clear_secs = 4\npressure_drain_secs = 8").unwrap();
        assert!(!custom.pressure_shed);
        assert_eq!((custom.pressure_hold_secs, custom.pressure_clear_secs, custom.pressure_drain_secs), (2, 4, 8));
        assert!(!engine_with("").pinned);
        assert!(engine_with("pinned = true").pinned);
        assert!(engine_with("args = [\"-ngl\", \"0\"]").cpu_only());
        assert!(!engine_with("args = [\"-ngl\", \"99\"]").cpu_only());
    }

    #[test]
    fn an_engine_may_declare_what_it_is_for() {
        let e = engine_with("uses = [\"summarize\", \"extract\"]
strengths = \"Fast on short documents.\"
limits = \"Weak past 8k tokens.\"
");
        assert!(e.validate_description().is_ok());
        assert_eq!(e.uses, vec!["summarize".to_string(), "extract".to_string()]);
        assert!(engine_with("").validate_description().is_ok());
    }

    #[test]
    fn bad_uses_strengths_and_limits_are_refused() {
        assert!(engine_with("uses = [\"Summarize\"]").validate_description().is_err(), "uppercase");
        assert!(engine_with("uses = [\"\"]").validate_description().is_err(), "empty");
        assert!(engine_with("uses = [\"two words\"]").validate_description().is_err(), "space");
        let many = (0..17).map(|i| format!("\"u{i}\"")).collect::<Vec<_>>().join(",");
        assert!(engine_with(&format!("uses = [{many}]")).validate_description().is_err(), "more than 16");
        assert!(engine_with(&format!("strengths = \"{}\"", "a".repeat(201))).validate_description().is_err(), "too long");
        assert!(engine_with("limits = \"one\\ntwo\"").validate_description().is_err(), "two lines");
    }

    fn config(role_members: &str, with_template: bool) -> Config {
        let template = if with_template { "[register.speech-diarize]\ncommand = \"asr\"\nargs = [\"--model\", \"${MODEL}\"]\n" } else { "" };
        let text = format!(
            "listen = \"127.0.0.1:1\"\ndata_dir = \"d\"\n[ledger]\ntotal_mb = 1000\nfloor_mb = 0\n{template}\n[[roles]]\nname = \"diarize\"\nchain = [{role_members}]\n"
        );
        toml::from_str(&text).expect("test config parses")
    }

    #[test]
    fn a_role_may_name_a_catalog_model_that_will_register_once_installed() {
        assert!(config("\"moss-transcribe-diarize\"", true).validate().is_ok());
    }

    #[test]
    fn a_role_naming_a_catalog_model_with_no_template_or_a_stranger_is_refused() {
        assert!(config("\"moss-transcribe-diarize\"", false).validate().is_err());
        assert!(config("\"no-such-model\"", true).validate().is_err());
    }

    fn media_config(extra: &str) -> Config {
        let text = format!(
            "listen = \"127.0.0.1:1\"
data_dir = \"data\"
[ledger]
total_mb = 20000
floor_mb = 0
[media]
comfyui_dir = \"comfy\"
{extra}"
        );
        toml::from_str(&text).expect("test config parses")
    }

    #[test]
    fn preempt_drain_defaults_and_accepts_an_immediate_cut() {
        assert_eq!(media_config("").ledger.preempt_drain_secs, 20);
        let ledger: LedgerConfig = toml::from_str("total_mb = 8000\nfloor_mb = 1000\npreempt_drain_secs = 0").unwrap();
        assert_eq!(ledger.preempt_drain_secs, 0);
        let saved = toml::to_string(&ledger).unwrap();
        assert_eq!(toml::from_str::<LedgerConfig>(&saved).unwrap().preempt_drain_secs, 0);
    }

    #[test]
    fn source_limits_live_in_the_media_section_and_keep_defaults() {
        let cfg = media_config("source_relation_limit = 7\nsource_cache_ttl_secs = 90000\nsource_cache_ttl_ceiling_secs = 3600\ncivitai_token_env = 'PRIVATE_CIVITAI_TOKEN'\n");
        let sources = &cfg.media.as_ref().unwrap().sources;
        assert_eq!(sources.source_relation_limit, 7);
        assert_eq!(sources.source_cache_ttl_secs, 90000);
        assert_eq!(sources.source_cache_ttl_ceiling_secs, 3600);
        assert_eq!(sources.source_concurrency, 2);
        assert_eq!(sources.search_cache_ttl_secs, 900);
        assert_eq!(sources.search_floor_downloads, 50);
        assert_eq!(sources.search_floor_likes, 5);
        let search = media_config("search_cache_ttl_secs = 60\nsearch_floor_downloads = 20\nsearch_floor_likes = 2\n").media.unwrap().sources;
        assert_eq!((search.search_cache_ttl_secs, search.search_floor_downloads, search.search_floor_likes), (60, 20, 2));
        assert_eq!(sources.civitai_token_env, "PRIVATE_CIVITAI_TOKEN");
        assert_eq!(media_config("").media.unwrap().sources.source_cache_ttl_secs, 21600);
    }

    #[test]
    fn trending_settings_share_the_media_section() {
        let cfg = media_config("trending_cache_ttl_secs = 86400\nunused_legacy_setting = true\n");
        let sources = cfg.media.unwrap().sources;
        assert_eq!(sources.trending_cache_ttl_secs, 86400);
        let defaults = media_config("").media.unwrap().sources;
        assert_eq!(defaults.trending_cache_ttl_secs, 900);
    }

    #[test]
    fn the_media_engine_runs_comfyui_on_localhost_with_dynamic_vram_left_on() {
        let cfg = media_config("model_paths = \"models.yaml\"
reserve_vram_gb = 2.5
cache_ram_gb = 8
port = 18190
");
        let engine = cfg.media.as_ref().unwrap().engine(&cfg.data_dir, MediaMode::Gentle);
        assert_eq!(engine.id, MEDIA_ENGINE_ID);
        assert_eq!(engine.port, 18190);
        assert_eq!(engine.uses, vec!["image".to_string(), "video".to_string()], "the catalog must not list it as a chat model");
        assert_eq!(engine.cwd, Some(PathBuf::from("comfy")));
        assert_eq!(engine.health_path, "/system_stats");
        assert!(!engine.gated && !engine.resident, "the resource states decide how it shares the machine, not the gate");
        assert_eq!(engine.args[0], "main.py");
        let at = |flag: &str| engine.args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("missing {flag}"));
        assert_eq!(engine.args[at("--port") + 1], "${PORT}");
        assert_eq!(engine.args[at("--listen") + 1], "127.0.0.1", "never reachable from the network");
        assert_eq!(engine.args[at("--reserve-vram") + 1], "2.5");
        assert_eq!(engine.args[at("--cache-ram") + 1], "8");
        assert_eq!(engine.args[at("--extra-model-paths-config") + 1], "models.yaml");
        assert!(engine.args.contains(&"--disable-auto-launch".to_string()));
        for forbidden in ["--highvram", "--gpu-only", "--novram", "--disable-dynamic-vram"] {
            assert!(!engine.args.contains(&forbidden.to_string()), "{forbidden} would turn dynamic VRAM off");
        }
        for dir in ["--output-directory", "--input-directory", "--temp-directory", "--user-directory"] {
            let path = &engine.args[at(dir) + 1];
            assert!(path.starts_with("data"), "{dir} belongs under Cogitator's data folder, not the install: {path}");
        }
    }

    #[test]
    fn the_media_engine_uses_the_installs_own_python_unless_told_otherwise() {
        let cfg = media_config("");
        let own = cfg.media.as_ref().unwrap().engine(&cfg.data_dir, MediaMode::Full).command;
        assert!(own.starts_with("comfy") && own.to_string_lossy().contains("venv"), "{own:?}");
        let cfg = media_config("python = \"py/python\"
");
        assert_eq!(cfg.media.as_ref().unwrap().engine(&cfg.data_dir, MediaMode::Full).command, PathBuf::from("py/python"));
    }

    #[test]
    fn gentle_leaves_room_for_the_desktop_and_full_uses_comfyuis_own_defaults() {
        let cfg = media_config("reserve_vram_gb = 3.0\ncache_ram_gb = 6\n");
        let media = cfg.media.as_ref().unwrap();
        let has = |mode, flag: &str| media.engine(&cfg.data_dir, mode).args.iter().any(|a| a == flag);
        assert!(has(MediaMode::Gentle, "--reserve-vram") && has(MediaMode::Gentle, "--cache-ram"));
        assert!(!has(MediaMode::Full, "--reserve-vram") && !has(MediaMode::Full, "--cache-ram"), "Full passes neither flag");
        let gentle = media.engine(&cfg.data_dir, MediaMode::Gentle).args;
        let at = gentle.iter().position(|a| a == "--reserve-vram").unwrap();
        assert_eq!(gentle[at + 1], "3");
        // Everything else is the same in both modes, so a switch changes only how much of the machine ComfyUI takes.
        let strip = |mut a: Vec<String>| {
            a.retain(|x| !["--reserve-vram", "3", "--cache-ram", "6"].contains(&x.as_str()));
            a
        };
        assert_eq!(strip(gentle), media.engine(&cfg.data_dir, MediaMode::Full).args);
    }

    #[test]
    fn a_media_section_with_no_resource_settings_still_reserves_video_memory_while_gentle() {
        let cfg = media_config("");
        let media = cfg.media.as_ref().unwrap();
        assert_eq!(media.reserve_vram_gb, Some(2.0));
        assert_eq!(media.ram_floor_mb, 4096);
    }

    #[test]
    fn model_folders_come_from_the_config_and_the_model_paths_file() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("extra_model_paths.yaml");
        std::fs::write(&yaml, "stability_matrix:\n    base_path: 'D:/Models'\n    checkpoints: Stable-diffusion\nother:\n    base_path: rel/models\n").unwrap();
        let mut cfg = media_config("model_dirs = [\"E:/direct\"]\n");
        cfg.media.as_mut().unwrap().comfyui_dir = dir.path().to_path_buf();
        let dirs = cfg.media.as_ref().unwrap().model_search_dirs();
        assert_eq!(dirs, vec![PathBuf::from("E:/direct"), PathBuf::from("D:/Models"), dir.path().join("rel/models")]);
        cfg.media.as_mut().unwrap().comfyui_dir = dir.path().join("nowhere");
        assert_eq!(cfg.media.as_ref().unwrap().model_search_dirs(), vec![PathBuf::from("E:/direct")], "no file, no extra folders");
    }

    #[test]
    fn a_media_section_adds_the_engine_once() {
        let mut cfg = media_config("");
        assert!(cfg.engines.is_empty(), "parsing alone adds nothing");
        cfg.add_media_engine();
        cfg.add_media_engine();
        assert_eq!(cfg.engines.iter().filter(|e| e.id == MEDIA_ENGINE_ID).count(), 1);
        assert!(cfg.validate().is_ok());
        let none: Config = toml::from_str("listen = \"127.0.0.1:1\"
data_dir = \"d\"
").unwrap();
        let mut none = none;
        none.add_media_engine();
        assert!(none.engines.is_empty());
    }

    #[test]
    fn a_media_engine_too_big_for_the_ledger_is_refused() {
        let mut cfg = media_config("memory_mb = 30000
");
        cfg.add_media_engine();
        assert!(cfg.validate().is_err());
    }

    fn fleet(chain: &str, peers: &str) -> Result<(), ConfigError> {
        let text = format!(
            "listen = \"127.0.0.1:1\"
data_dir = \"d\"
name = \"alpha\"
{peers}
[[roles]]
name = \"main\"
chain = [{chain}]
"
        );
        toml::from_str::<Config>(&text).expect("test config parses").validate()
    }

    #[test]
    fn a_peer_may_list_several_addresses_and_needs_at_least_one() {
        let two = "[[peers]]
name = \"bazzite\"
urls = [\"http://192.0.2.60:8470\", \"http://198.51.100.28:8470/\"]
";
        assert!(fleet("\"gemma@bazzite\"", two).is_ok());
        let both = "[[peers]]
name = \"bazzite\"
url = \"http://192.0.2.60:8470\"
urls = [\"http://198.51.100.28:8470\"]
";
        assert!(fleet("\"gemma@bazzite\"", both).is_ok());
        let cfg: Config = toml::from_str(&format!("listen = \"127.0.0.1:1\"
data_dir = \"d\"
{both}")).unwrap();
        assert_eq!(cfg.peers[0].addresses(), vec!["http://192.0.2.60:8470", "http://198.51.100.28:8470"]);
        let none = "[[peers]]
name = \"bazzite\"
";
        assert!(fleet("\"gemma@bazzite\"", none).is_err());
        let bad = "[[peers]]
name = \"bazzite\"
urls = [\"http://192.0.2.60:8470\", \"198.51.100.28:8470\"]
";
        assert!(fleet("\"gemma@bazzite\"", bad).is_err());
    }

    const BRAVO: &str = "[[peers]]
name = \"bravo\"
url = \"http://192.0.2.154:8470\"
";

    fn sd_config(extra: &str) -> Config {
        let text = format!(
            "listen = \"127.0.0.1:1\"
data_dir = \"data\"
[ledger]
total_mb = 20000
floor_mb = 0
[sd]
command = \"engines/sd-server\"
port_base = 18400
{extra}"
        );
        let mut cfg: Config = toml::from_str(&text).expect("test config parses");
        cfg.add_sd_engines();
        cfg
    }

    const MOSS: &str = "[[sd.models]]
name = \"moss-image\"
memory_mb = 6000
steps = 20
cfg = 3.0
args = [\"--diffusion-model\", \"moss.gguf\", \"--offload-to-cpu\"]
";

    #[test]
    fn each_sd_model_becomes_an_engine_that_listens_where_the_manager_says() {
        let cfg = sd_config(&format!("{MOSS}[[sd.models]]
name = \"reel\"
kind = \"video\"
memory_mb = 9000
port = 18450
"));
        cfg.validate().unwrap();
        let sd = cfg.sd.as_ref().unwrap();
        assert_eq!((sd.model("moss-image").map(|m| m.kind), sd.model("reel").map(|m| m.kind)), (Some(SdKind::Image), Some(SdKind::Video)));
        let moss = cfg.engines.iter().find(|e| e.id == "sd-moss-image").expect("the model is an engine");
        assert_eq!(moss.port, 18400, "a model with no port takes the next one from the base");
        assert_eq!(moss.args, ["--listen-ip", "127.0.0.1", "--listen-port", "${PORT}", "--diffusion-model", "moss.gguf", "--offload-to-cpu"]);
        assert_eq!((moss.memory_mb, moss.idle_ttl_secs, moss.health_path.as_str()), (6000, 600, "/sdcpp/v1/capabilities"));
        assert_eq!(moss.command, PathBuf::from("engines/sd-server"));
        assert_eq!(moss.cwd, Some(PathBuf::from("engines")), "the libraries beside the binary are found from its own folder");
        assert_eq!(cfg.engines.iter().find(|e| e.id == "sd-reel").unwrap().port, 18450);
    }

    #[test]
    fn two_sd_models_may_not_share_a_name_or_use_one_that_breaks_a_path() {
        assert!(sd_config(&format!("{MOSS}{MOSS}")).validate().is_err());
        assert!(sd_config("[[sd.models]]
name = \"a/b\"
memory_mb = 1
").validate().is_err());
        assert!(sd_config("[[sd.models]]
name = \"a b\"
memory_mb = 1
").validate().is_err());
        assert!(sd_config(MOSS).validate().is_ok());
    }

    #[test]
    fn sd_models_parse_sampling_extras_and_default_to_no_edit_support() {
        let cfg = sd_config(MOSS);
        let model = &cfg.sd.as_ref().unwrap().models[0];
        assert!(!model.edit);
        assert_eq!(model.sigmas, None);
        assert_eq!(model.scheduler, None);
        let cfg = sd_config(&format!("{MOSS}sigmas = [1.0, 0.5, 0.0]\nscheduler = 'discrete'\nedit = true\n"));
        cfg.validate().unwrap();
        let model = &cfg.sd.as_ref().unwrap().models[0];
        assert!(model.edit);
        assert_eq!(model.sigmas, Some(vec![1.0, 0.5, 0.0]));
        assert_eq!(model.scheduler.as_deref(), Some("discrete"));
    }

    #[test]
    fn sd_sigmas_need_two_to_1001_finite_non_negative_values() {
        for sigmas in ["[]", "[1.0]", "[-0.1, 0.0]", "[nan, 0.0]", "[inf, 0.0]", "[-inf, 0.0]"] {
            let cfg = sd_config(&format!("{MOSS}sigmas = {sigmas}\n"));
            assert!(cfg.validate().unwrap_err().to_string().contains("sigmas"));
        }
        for (count, valid) in [(2, true), (1001, true), (1002, false)] {
            let sigmas = vec!["0.0"; count].join(", ");
            assert_eq!(sd_config(&format!("{MOSS}sigmas = [{sigmas}]\n")).validate().is_ok(), valid);
        }
    }

    #[test]
    fn a_model_the_file_already_declares_as_an_engine_is_left_as_written() {
        let mut cfg = sd_config(MOSS);
        let written = cfg.engines.pop().unwrap();
        let mut custom = written.clone();
        custom.memory_mb = 1234;
        cfg.engines.push(custom);
        cfg.add_sd_engines();
        assert_eq!(cfg.engines.iter().filter(|e| e.id == "sd-moss-image").count(), 1);
        assert_eq!(cfg.engines[0].memory_mb, 1234);
    }

    #[test]
    fn a_role_may_name_a_model_on_a_declared_peer() {
        assert!(fleet("\"gemma@bravo\"", BRAVO).is_ok());
        assert_eq!(split_member("gemma@bravo"), ("gemma", Some("bravo")));
        assert_eq!(split_member("gemma"), ("gemma", None));
    }

    #[test]
    fn a_member_on_an_undeclared_peer_or_a_bad_peer_is_refused() {
        assert!(fleet("\"gemma@charlie\"", BRAVO).is_err());
        assert!(fleet("\"gemma@bravo\"", "[[peers]]
name = \"bravo\"
url = \"192.0.2.154\"
").is_err());
        assert!(fleet("\"gemma@alpha\"", "[[peers]]
name = \"alpha\"
url = \"http://x:1\"
").is_err());
        let twice = format!("{BRAVO}{BRAVO}");
        assert!(fleet("\"gemma@bravo\"", &twice).is_err());
    }
}
