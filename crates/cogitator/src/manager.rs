//! Starts, watches and stops engine processes under the memory ledger.
//!
//! Loads are serialized by one admit lock, so the ledger plan and the eviction it implies
//! are never interleaved with another load. Ledger changes happen synchronously under a
//! std mutex and never across an await.

mod memory_lease;

use crate::gate::Gate;
use cogitator_core::config::{Config, EngineConfig, LeaseConfig, MEDIA_ENGINE_ID, RegisterTemplate};
use cogitator_core::keys::Class;
use cogitator_core::ledger::{Admission, Entry, Ledger};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub use memory_lease::{LeaseError, LeaseRequest, LeaseStatus, LeaseView, MemoryLease, Renewal, spawn_lease_keeper};
use tokio::process::{Child, Command};

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("no such model")]
    NotFound,
    #[error("not enough memory to load this model")]
    NoCapacity,
    #[error("engine failed to start: {0}")]
    StartFailed(String),
    #[error("a low-priority request would have to evict another model")]
    Deferred,
    #[error("the load gate is closed: {0}")]
    GateClosed(String),
    #[error("the engine was preempted by an interactive request")]
    Preempted(u64),
}

/// What an owner's request to unload one model came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unload {
    Done,
    NotLoaded,
    Busy,
    /// An always-on service: it is not unloaded by hand, since it would only be started again.
    Resident,
}

/// What a probe of a model or role found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Loaded and not in use; this model would answer now.
    Idle(String),
    /// Not loaded, but it would load without evicting anything.
    Loadable(String),
    /// Every candidate is busy or would need an eviction this caller may not cause.
    Busy,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ShareAvailability {
    Ready,
    Loading,
    Working,
    Busy,
    Unavailable,
}

struct Engine {
    cfg: EngineConfig,
    load_lock: tokio::sync::Mutex<()>,
    child: Mutex<Option<Child>>,
    run: Mutex<Arc<tokio::sync::watch::Sender<bool>>>,
}

#[derive(Default)]
struct ElasticStatus {
    yielded: Option<Vec<String>>,
    busy_since: Option<Instant>,
    last_self_heal: Option<(Instant, u64)>,
    self_heals: u64,
}

enum JobLogState {
    Unopened,
    Open(Arc<crate::jobs::JobLog>),
    Unavailable { retry_at: Instant, error: Arc<io::Error> },
}

pub struct Manager {
    data_dir: PathBuf,
    started: Instant,
    ledger: Mutex<Ledger>,
    ledger_total_mb: u64,
    ledger_floor_mb: u64,
    warm_waiting: Mutex<HashMap<String, String>>,
    admit: tokio::sync::Mutex<()>,
    engines: RwLock<HashMap<String, Arc<Engine>>>,
    templates: HashMap<String, RegisterTemplate>,
    media: Option<cogitator_core::config::MediaConfig>,
    sd: Option<cogitator_core::config::SdConfig>,
    port_base: u16,
    roles: HashMap<String, Vec<String>>,
    /// Roles whose requests go to the least busy member rather than the first.
    spread: HashSet<String>,
    spread_timeouts: HashMap<String, u64>,
    trust_unhashed: HashSet<String>,
    role_defaults: HashMap<String, std::collections::BTreeMap<String, serde_json::Value>>,
    elastic_status: Mutex<HashMap<String, ElasticStatus>>,
    /// Requests this host has in flight per chain member (`model` or `model@peer`), for spreading.
    member_load: Mutex<HashMap<String, u32>>,
    /// Keeps gated engines off a desktop GPU while the person is there; absent when the config has no `[gate]`.
    gate: Option<Arc<Gate>>,
    http: reqwest::Client,
    /// When outside servers were last asked to yield video memory, so a busy gate does not ask them on every request.
    last_yield_ask: Mutex<HashMap<String, Instant>>,
    pressure_shedding: Mutex<HashSet<String>>,
    preempt_drain_secs: u64,
    /// Warm engines the owner took down by hand, with when the keeper may bring each back; a manual yield means the
    /// memory is wanted for something Cogitator does not know about yet.
    warm_hold: Mutex<HashMap<String, Instant>>,
    /// Ids named in `[ledger].warm`, applied to engines registered later as well.
    warm_names: HashSet<String>,
    /// When each model last served a request, kept across restarts.
    usage: crate::usage::UsageLog,
    jobs: Mutex<JobLogState>,
    /// Memory leases held by other programs, plus the engines waiting to load again when those leases end.
    leases: Mutex<memory_lease::LeaseState>,
    lease_cfg: LeaseConfig,
    /// Lets only one lease request at a time unload engines.
    lease_turn: tokio::sync::Mutex<()>,
    /// Keeps one refresh of the leased memory from overwriting a newer one.
    lease_refresh: std::sync::Mutex<()>,
    /// Lease requests still waiting for memory. Nothing is restored while there is one.
    lease_waiting: std::sync::atomic::AtomicUsize,
}

/// How long a manual unload or yield keeps the warm keeper from loading a warm engine again.
const WARM_HOLD: Duration = Duration::from_secs(15 * 60);

/// How long a request waits for an elastic guest to report ready after models were unloaded to make room for it. The
/// guest's own gate needs about ten seconds of a clear card before it says so.
const GUEST_ROOM_WAIT: Duration = Duration::from_secs(40);

/// An elastic guest's status answer, reduced to what making room needs.
struct GuestStatus {
    ready: bool,
    reasons: Vec<String>,
}
const SELF_HEAL_COOLDOWN: Duration = Duration::from_secs(15 * 60);
const RESIDENT_REFUSAL_REMINDER: Duration = Duration::from_secs(10 * 60);

/// Counts one in-flight request on a chain member while it lives.
pub struct LoadHold {
    manager: Arc<Manager>,
    member: String,
}

impl Drop for LoadHold {
    fn drop(&mut self) {
        let mut load = self.manager.member_load.lock().unwrap();
        if let Some(n) = load.get_mut(&self.member) {
            *n = n.saturating_sub(1);
        }
    }
}

/// An elastic engine is a guest on the GPU, so it gives the whole card back to a game or a pause. One that runs on the
/// CPU has nothing to give back, and one marked `stays_up` is not stopped: its own load gate steps aside and hands the
/// request to other servers, so its port keeps answering.
fn cedes_gpu(cfg: &EngineConfig) -> bool {
    cfg.elastic && !cfg.cpu_only() && !cfg.stays_up
}

/// An elastic engine is always on too.
fn always_on(mut cfg: EngineConfig, warm: &HashSet<String>) -> EngineConfig {
    if cfg.elastic {
        cfg.resident = true;
    }
    if warm.contains(&cfg.id) {
        cfg.warm = true;
    }
    cfg
}

/// A lease protects interactive work and keeps an engine from idling out.
pub struct Lease {
    manager: Arc<Manager>,
    id: String,
    pub port: u16,
    class: Class,
    run: Arc<tokio::sync::watch::Sender<bool>>,
}

impl Lease {
    /// The engine this lease holds.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_preempted(&self) -> bool {
        *self.run.borrow()
    }

    pub async fn preempted(&self) {
        let _ = self.run.subscribe().wait_for(|cut| *cut).await;
    }

    pub fn retry_after(&self) -> u64 {
        self.manager.preempt_drain_secs.max(1)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let now = self.manager.now_ms();
        let mut ledger = self.manager.ledger.lock().unwrap();
        if self.manager.engine(&self.id).is_none_or(|engine| !Arc::ptr_eq(&self.run, &engine.run.lock().unwrap())) {
            return;
        }
        if let Some(e) = ledger.get_mut(&self.id) {
            e.in_flight = e.in_flight.saturating_sub(1);
            if self.class == Class::Interactive {
                e.interactive_in_flight = e.interactive_in_flight.saturating_sub(1);
            }
            e.last_used = now;
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ModelState {
    pub id: String,
    pub state: &'static str,
    pub memory_mb: u64,
    pub in_flight: u32,
    pub draining: bool,
    /// Lower numbers are more important and are evicted last.
    pub priority: u8,
    /// How long the model may sit idle before it is unloaded.
    pub idle_ttl_secs: u64,
    /// An always-on service: started with Cogitator, never idled out.
    pub resident: bool,
    /// Kept loaded while nothing needs the memory, and loaded again when the memory comes back.
    pub warm: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
    /// A guest on a shared device that counts for nothing on the ledger and steps aside by itself.
    pub elastic: bool,
    /// Why an elastic engine has stepped aside right now; absent when it has not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yielded: Option<Vec<String>>,
    /// When Cogitator last restarted this engine for staying busy, in seconds since the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_healed_at: Option<u64>,
    /// How many stuck-busy restarts Cogitator has initiated since it started.
    pub self_heals: u64,
    /// Seconds until an idle, loaded model is unloaded; absent when it is not loaded or has requests in flight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unloads_in_secs: Option<u64>,
    /// How long a loaded model with nothing in flight has been idle; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_secs: Option<u64>,
    /// When this model last took a request, in seconds since the Unix epoch; absent when none has been seen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_served: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct LedgerView {
    pub budget_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub residents_mb: u64,
    pub reserved_mb: u64,
    pub warm_unfit: Vec<String>,
    /// MB the ledger holds back for memory leases. The free memory figure does not include it.
    pub leased_mb: u64,
    /// Leases currently held.
    pub leases: Vec<LeaseView>,
    /// Engines unloaded for leases and still waiting to load again.
    pub restoring: Vec<String>,
    /// Video memory, in MB, that a new lease could be given right now, counting engines that could be unloaded for
    /// it. It is 0 during a game or an owner pause. This is an estimate, because a job sent straight to an engine can
    /// lower it. On a Mac, video and system memory are one pool, and this figure covers that pool.
    pub lendable_mb: u64,
    /// What this machine is, so the model browser can judge formats and offload for it and for its peers.
    pub platform: crate::platform::Platform,
    pub models: Vec<ModelState>,
}

impl Manager {
    pub fn new(cfg: &Config) -> Arc<Self> {
        Self::with_gate(cfg, cfg.gate.clone().map(|g| Arc::new(Gate::new(g))))
    }

    /// Like `new`, with the gate given (a test supplies one with its own sensors).
    pub fn with_gate(cfg: &Config, gate: Option<Arc<Gate>>) -> Arc<Self> {
        let warm: HashSet<String> = cfg.ledger.warm.iter().cloned().collect();
        let engines = cfg
            .engines
            .iter()
            .map(|e| {
                (e.id.clone(), Arc::new(Engine { cfg: always_on(e.clone(), &warm), load_lock: tokio::sync::Mutex::new(()), child: Mutex::new(None), run: Mutex::new(Arc::new(tokio::sync::watch::channel(false).0)) }))
            })
            .collect();
        let manager = Arc::new(Self {
            data_dir: cfg.data_dir.clone(),
            started: Instant::now(),
            ledger: Mutex::new(Ledger::new(cfg.ledger.budget_mb())),
            ledger_total_mb: cfg.ledger.total_mb,
            ledger_floor_mb: cfg.ledger.floor_mb,
            warm_waiting: Mutex::new(HashMap::new()),
            admit: tokio::sync::Mutex::new(()),
            engines: RwLock::new(engines),
            templates: cfg.register.clone(),
            media: cfg.media.clone(),
            sd: cfg.sd.clone(),
            port_base: cfg.register_port_base,
            roles: cfg.roles.iter().map(|r| (r.name.clone(), r.chain.clone())).collect(),
            spread: cfg.roles.iter().filter(|r| r.spread).map(|r| r.name.clone()).collect(),
            spread_timeouts: cfg.roles.iter().map(|r| (r.name.clone(), r.spread_timeout_secs)).collect(),
            trust_unhashed: cfg.roles.iter().filter(|r| r.trust_unhashed).map(|r| r.name.clone()).collect(),
            role_defaults: cfg.roles.iter().map(|r| (r.name.clone(), r.body_defaults.clone())).collect(),
            elastic_status: Mutex::new(HashMap::new()),
            member_load: Mutex::new(HashMap::new()),
            gate,
            warm_hold: Mutex::new(HashMap::new()),
            warm_names: warm,
            usage: crate::usage::UsageLog::open(&cfg.data_dir),
            jobs: Mutex::new(JobLogState::Unopened),
            http: reqwest::Client::builder().no_proxy().build().expect("http client"),
            last_yield_ask: Mutex::new(HashMap::new()),
            pressure_shedding: Mutex::new(HashSet::new()),
            preempt_drain_secs: cfg.ledger.preempt_drain_secs,
            leases: Mutex::new(memory_lease::LeaseState::load(&cfg.data_dir)),
            lease_cfg: cfg.lease.clone(),
            lease_turn: tokio::sync::Mutex::new(()),
            lease_refresh: std::sync::Mutex::new(()),
            lease_waiting: std::sync::atomic::AtomicUsize::new(0),
        });
        manager.validate_memory();
        manager
    }

    fn warm_unfit(engines: &HashMap<String, Arc<Engine>>, residents_mb: u64, budget_mb: u64) -> Vec<String> {
        let mut warm: Vec<_> = engines.values().filter(|e| e.cfg.warm && !e.cfg.resident).collect();
        warm.sort_by(|a, b| a.cfg.id.cmp(&b.cfg.id));
        let mut remaining = budget_mb.saturating_sub(residents_mb);
        warm.into_iter().filter_map(|e| {
            let mb = e.cfg.ledger_mb();
            if mb <= remaining {
                remaining -= mb;
                None
            } else {
                Some(e.cfg.id.clone())
            }
        }).collect()
    }

    fn validate_memory(&self) {
        let mut ledger = self.ledger.lock().unwrap();
        let engines = self.engines.read().unwrap();
        self.validate_memory_for(&mut ledger, &engines);
    }

    fn validate_memory_for(&self, ledger: &mut Ledger, engines: &HashMap<String, Arc<Engine>>) {
        let mut residents: Vec<_> = engines.values().filter(|e| e.cfg.resident).map(|e| (e.cfg.id.clone(), e.cfg.ledger_mb())).collect();
        residents.sort_by(|a, b| a.0.cmp(&b.0));
        ledger.set_residents(residents.clone());
        let residents_mb = ledger.residents_mb();
        let budget_mb = ledger.budget_mb();
        if residents_mb > budget_mb || residents_mb.saturating_add(self.ledger_floor_mb) > self.ledger_total_mb {
            tracing::error!(?residents, residents_mb, floor_mb = self.ledger_floor_mb, total_mb = self.ledger_total_mb, budget_mb, "resident engines and the floor do not fit; essential services cannot all load");
        }
        let warm_unfit = Self::warm_unfit(engines, residents_mb, budget_mb);
        if !warm_unfit.is_empty() {
            tracing::warn!(?warm_unfit, residents_mb, budget_mb, "warm engines do not fit beside the residents; they wait for memory");
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn jobs(&self) -> io::Result<Arc<crate::jobs::JobLog>> {
        let mut state = self.jobs.lock().unwrap();
        match &*state {
            JobLogState::Open(log) => return Ok(log.clone()),
            JobLogState::Unavailable { retry_at, error } if Instant::now() < *retry_at => {
                return Err(io::Error::new(error.kind(), error.clone()));
            }
            _ => {}
        }
        let was_unavailable = matches!(*state, JobLogState::Unavailable { .. });
        match crate::jobs::JobLog::open(&self.data_dir) {
            Ok(log) => {
                if was_unavailable {
                    tracing::info!("The job log is available again.");
                }
                *state = JobLogState::Open(log.clone());
                Ok(log)
            }
            Err(error) => {
                if !was_unavailable {
                    tracing::warn!(error = ?error.kind(), "The job log is unavailable.");
                }
                let error = Arc::new(error);
                *state = JobLogState::Unavailable { retry_at: Instant::now() + Duration::from_secs(30), error: error.clone() };
                Err(io::Error::new(error.kind(), error))
            }
        }
    }

    pub(crate) fn start_job(
        self: &Arc<Self>,
        kind: crate::jobs::Kind,
        route: Option<&str>,
        model: Option<&str>,
        activity: &str,
    ) -> Option<crate::jobs::Guard> {
        let log = self.jobs().ok()?;
        log.attach(self);
        let result = (|| {
            let job = log.begin(kind, route, model, activity)?;
            job.running()?;
            Ok(job)
        })();
        match result {
            Ok(job) => Some(job),
            Err(error) => {
                crate::jobs::warn_unavailable(&error);
                None
            }
        }
    }

    pub fn usage(&self) -> &crate::usage::UsageLog {
        &self.usage
    }

    /// The `[media]` settings, when this host generates media.
    pub fn media_config(&self) -> Option<&cogitator_core::config::MediaConfig> {
        self.media.as_ref()
    }

    /// The `[sd]` models, when this host runs stable-diffusion.cpp.
    pub fn sd_config(&self) -> Option<&cogitator_core::config::SdConfig> {
        self.sd.as_ref()
    }

    /// The priority a catalog model of `kind` gets when it is registered as an engine, if the config can serve that kind.
    pub fn template_priority(&self, kind: &str) -> Option<u8> {
        self.templates.get(kind).map(|t| t.priority)
    }

    pub fn has_model(&self, id: &str) -> bool {
        self.engines.read().unwrap().values().any(|e| e.cfg.id == id || e.cfg.serves_name(id)) || self.roles.contains_key(id)
    }

    pub fn is_role(&self, id: &str) -> bool {
        self.roles.contains_key(id)
    }

    /// The request fields a role fills in when the caller leaves them out.
    pub fn role_defaults(&self, name: &str) -> std::collections::BTreeMap<String, serde_json::Value> {
        self.role_defaults.get(name).cloned().unwrap_or_default()
    }

    pub(crate) fn model_candidates(&self, name: &str) -> Vec<String> {
        let engines = self.engines.read().unwrap();
        if let Some(engine) = engines.get(name) {
            return std::iter::once(name.to_string()).chain(engine.cfg.backups.iter().cloned()).collect();
        }
        let mut ids: Vec<String> = engines.values().filter(|e| e.cfg.serves_name(name)).map(|e| e.cfg.id.clone()).collect();
        ids.sort();
        ids
    }

    /// The models that may serve a name, in order: a model and its backups, a role's explicit chain,
    /// or the engines that list the name in `serves`.
    pub fn candidates(&self, name: &str) -> Vec<String> {
        // A role wins over an engine of the same name, so a role can put the local engine first and peers after it.
        if let Some(chain) = self.roles.get(name) {
            return chain.clone();
        }
        let ids = self.model_candidates(name);
        // A served name (`laya:pilot`) that lands on one engine follows that engine's role, if it has one.
        if let [only] = ids.as_slice()
            && let Some(chain) = self.roles.get(only)
        {
            return chain.clone();
        }
        ids
    }

    /// The engine a request for `name` reaches through a served-name pattern, when it is not named by id or role.
    pub fn engine_serving(&self, name: &str) -> Option<String> {
        if self.roles.contains_key(name) {
            return None;
        }
        let engines = self.engines.read().unwrap();
        if engines.contains_key(name) {
            return None;
        }
        let mut ids = engines.values().filter(|e| e.cfg.serves_name(name)).map(|e| e.cfg.id.clone());
        let first = ids.next()?;
        ids.next().is_none().then_some(first)
    }

    /// True when requests for `name` should go to the least busy member of its chain.
    pub fn is_spread(&self, name: &str) -> bool {
        self.spread.contains(name) || self.engine_serving(name).is_some_and(|id| self.spread.contains(&id))
    }

    pub fn trust_unhashed(&self, name: &str) -> bool {
        self.trust_unhashed.contains(name)
    }

    pub fn spread_timeout_secs(&self, name: &str) -> u64 {
        self.spread_timeouts.get(name).copied().unwrap_or(120)
    }

    /// The model name an engine's own API expects, when it differs from the name clients ask for.
    pub fn upstream_model(&self, id: &str) -> Option<String> {
        self.engine(id).and_then(|e| e.cfg.upstream_model.clone())
    }

    /// JSON fields the engine wants added to a request that lacks them.
    pub fn body_defaults(&self, id: &str) -> std::collections::BTreeMap<String, serde_json::Value> {
        self.engine(id).map(|e| e.cfg.body_defaults.clone()).unwrap_or_default()
    }

    /// The first request body field this engine cannot serve that `body` carries, if any. Only a JSON object is checked.
    pub fn rejected_field(&self, id: &str, body: &[u8]) -> Option<String> {
        let rejects = self.engine(id).map(|e| e.cfg.rejects.clone()).unwrap_or_default();
        if rejects.is_empty() {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(body).ok()?;
        let object = v.as_object()?;
        rejects.into_iter().find(|field| object.get(field).is_some_and(|x| !x.is_null()))
    }

    pub fn is_elastic(&self, id: &str) -> bool {
        self.engine(id).is_some_and(|e| e.cfg.elastic)
    }

    pub fn yield_reasons(&self, id: &str) -> Option<Vec<String>> {
        self.elastic_status.lock().unwrap().get(id).and_then(|s| s.yielded.clone())
    }

    /// Counts one request in flight on a chain member until the returned guard is dropped.
    pub fn hold(self: &Arc<Self>, member: &str) -> LoadHold {
        *self.member_load.lock().unwrap().entry(member.to_string()).or_insert(0) += 1;
        LoadHold { manager: self.clone(), member: member.to_string() }
    }

    /// Puts the least busy member of `chain` first. A local engine that has stepped aside sorts last; ties keep the
    /// order of the chain.
    pub fn order_by_load(&self, chain: &mut [String]) {
        let load = self.member_load.lock().unwrap();
        let status = self.elastic_status.lock().unwrap();
        let key = |m: &String| -> u32 {
            let local = !m.contains('@');
            load.get(m).copied().unwrap_or(0) + if local && status.get(m).is_some_and(|s| s.yielded.is_some()) { 1000 } else { 0 }
        };
        chain.sort_by_key(key);
    }

    pub fn gate(&self) -> Option<&Arc<Gate>> {
        self.gate.as_ref()
    }

    pub fn pressure_status(&self) -> Option<crate::gate::PressureStatus> {
        let gate = self.gate.as_ref()?;
        let ledger = self.ledger.lock().unwrap();
        let mut status = gate.pressure_status(ledger.used_mb());
        let mut shedding = self.pressure_shedding.lock().unwrap();
        if !status.active {
            shedding.retain(|id| ledger.entries().iter().any(|e| &e.id == id && e.draining));
        }
        status.shedding = shedding.iter().cloned().collect();
        status.draining = ledger.entries().iter().filter(|e| e.draining && shedding.contains(&e.id)).map(|e| e.id.clone()).collect();
        status.shedding.sort();
        status.draining.sort();
        Some(status)
    }

    async fn shed_pressure(self: &Arc<Self>) {
        let Some(gate) = self.gate.as_ref() else { return };
        let _admit = self.admit.lock().await;
        // Read under the lock, because a memory lease can hold the lock long enough for an earlier answer to go stale.
        let spare_media = gate.sample().games.is_empty() && self.has_outside_work(MEDIA_ENGINE_ID).await;
        let Some(status) = self.pressure_status().filter(|s| s.active) else { return };
        let forced = gate.forces_unload();
        let sample = gate.sample();
        let shortfall = sample.vram_free_mb.map_or(0, |free| gate.config().headroom_mb(sample.vram_total_mb).saturating_sub(free));
        let target = if gate.media_hold().is_some() { 0 } else { status.budget_mb.unwrap_or(status.loaded_mb).min(status.loaded_mb.saturating_sub(shortfall)) };
        let victims = {
            let mut ledger = self.ledger.lock().unwrap();
            // Draining engines already promise this memory back; another tick must not select extra victims for it.
            let mut projected = ledger.entries().iter().filter(|e| !e.draining).map(|e| e.mb).sum::<u64>();
            let mut candidates: Vec<_> = ledger.entries().iter().filter(|e| {
                e.mb > 0 && !e.draining && !(spare_media && e.id == MEDIA_ENGINE_ID) && self.engine(&e.id).is_some_and(|engine| {
                    !engine.cfg.pinned && !engine.cfg.cpu_only() && engine.child.lock().unwrap().as_ref().and_then(|c| c.id()).and_then(|pid| gate.process_vram_mb(pid)) != Some(0)
                })
            }).cloned().collect();
            candidates.sort_by(|a, b| a.warm.cmp(&b.warm).then(b.priority.cmp(&a.priority)).then(a.last_used.cmp(&b.last_used)).then(a.id.cmp(&b.id)));
            let mut victims = Vec::new();
            for candidate in candidates {
                if projected <= target {
                    break;
                }
                projected = projected.saturating_sub(candidate.mb);
                ledger.get_mut(&candidate.id).unwrap().draining = true;
                victims.push(candidate.id);
            }
            victims
        };
        if victims.is_empty() {
            return;
        }
        self.pressure_shedding.lock().unwrap().extend(victims.iter().cloned());
        let why = forced.unwrap_or_else(|| "loaded engines exceed the external memory budget".to_string());
        tracing::info!(%why, external_mb = ?status.external_mb, budget_mb = ?status.budget_mb, loaded_mb = status.loaded_mb, engines = %victims.join(", "), "shedding video memory pressure");
        let manager = self.clone();
        tokio::spawn(async move { manager.ask_outsiders_to_yield().await; });
        for id in victims {
            let manager = self.clone();
            let engine = self.engine(&id).unwrap();
            let run = engine.run.lock().unwrap().clone();
            let drain_secs = gate.config().pressure_drain_secs;
            tokio::spawn(async move {
                let started = Instant::now();
                while manager.is_busy(&id) && (drain_secs == 0 || started.elapsed() < Duration::from_secs(drain_secs)) {
                    if *run.borrow() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let _own = engine.load_lock.lock().await;
                let _admit = manager.admit.lock().await;
                {
                    let mut ledger = manager.ledger.lock().unwrap();
                    if !Arc::ptr_eq(&run, &engine.run.lock().unwrap()) || !ledger.entries().iter().any(|e| e.id == id && e.draining) {
                        return;
                    }
                    if ledger.entries().iter().any(|e| e.id == id && e.in_flight > 0) {
                        run.send_replace(true);
                    }
                    ledger.remove(&id);
                }
                manager.kill(&id).await;
            });
        }
    }

    /// Pressure admission applies to every GPU engine; presence and game gating also apply to gated on-demand engines.
    fn gate_refusal(&self, cfg: &EngineConfig, class: Class, loaded: bool) -> Option<String> {
        self.refresh_lease();
        if let Some(why) = self.lease_refusal(cfg, loaded) {
            return Some(why);
        }
        if !loaded && let Some(why) = self.commit_refusal() {
            return Some(why);
        }
        let gate = self.gate.as_ref()?;
        // An elastic guest is always on and weighs nothing, so nothing else holds it off; a game or a pause still does.
        if cedes_gpu(cfg)
            && let Some(why) = gate.media_hold()
        {
            return Some(why);
        }
        // Idle engines the ledger would evict for this one are not a reason to refuse it; a background caller evicts nothing.
        let reclaimable: u64 = if class == Class::Low {
            0
        } else {
            let ledger = self.ledger.lock().unwrap();
            ledger.entries().iter().filter(|e| e.id != cfg.id && !e.resident && !e.draining && e.in_flight == 0 && (e.warm || e.priority >= cfg.priority)).map(|e| e.mb).sum()
        };
        if !loaded {
            let (loaded_mb, pressure_reclaimable) = {
                let ledger = self.ledger.lock().unwrap();
                let busy_mb = if class == Class::Interactive {
                    ledger.entries().iter().filter(|e| e.id != cfg.id && !e.resident && !e.draining && e.in_flight > 0 && e.interactive_in_flight == 0).map(|e| e.mb).sum()
                } else {
                    0
                };
                (ledger.used_mb(), reclaimable + busy_mb)
            };
            if let Some(why) = gate.pressure_refusal(loaded_mb, if cfg.cpu_only() { 0 } else { cfg.ledger_mb() }, pressure_reclaimable, cfg.gated || cfg.warm || cfg.resident) {
                return Some(why);
            }
        }
        if !(cfg.gated && !cfg.resident) {
            return None;
        }
        // A warm engine loads while the person is at the machine (that is the point of keeping it ready); a game, a pause
        // and a lack of free video memory still hold it off, so it never competes with the desktop.
        let gate_class = if cfg.warm && class == Class::Low { Class::Normal } else { class };
        gate.check_reclaiming(gate_class, cfg.memory_mb, loaded, reclaimable).err()
    }

    /// How much video memory must come back before this engine can load, going by what the card really has free rather than
    /// what the ledger believes: the desktop, a browser or another program may hold memory the ledger cannot see. Only a
    /// gated engine on a machine with a gate and a readable sensor is measured; everything else counts as zero.
    fn measured_shortfall(&self, cfg: &EngineConfig) -> u64 {
        let Some(gate) = self.gate.as_ref() else { return 0 };
        if !cfg.gated || cfg.resident || cfg.elastic {
            return 0;
        }
        let sample = gate.sample();
        let Some(free) = sample.vram_free_mb else { return 0 };
        (cfg.memory_mb + gate.config().headroom_mb(sample.vram_total_mb)).saturating_sub(free)
    }

    /// The gated engines that are loaded now: id, MB, requests in flight, and seconds until an idle one unloads.
    pub fn gated_loaded(&self) -> Vec<(String, u64, u32, Option<u64>)> {
        let now = self.now_ms();
        let ledger = self.ledger.lock().unwrap();
        ledger
            .entries()
            .iter()
            .filter_map(|e| {
                let cfg = self.engine(&e.id)?.cfg.clone();
                (cfg.gated && !cfg.resident).then(|| {
                    let left = (e.in_flight == 0 && !cfg.warm).then(|| (cfg.idle_ttl_secs * 1000).saturating_sub(now.saturating_sub(e.last_used)).div_ceil(1000));
                    (e.id.clone(), e.mb, e.in_flight, left)
                })
            })
            .collect()
    }

    /// The engines Cogitator has running: id, process id, the MB the ledger holds for it, and whether it is an elastic guest.
    pub fn engine_procs(&self) -> Vec<crate::vram::EngineProc> {
        let ledger = self.ledger.lock().unwrap();
        let engines = self.engines.read().unwrap();
        let mut out: Vec<crate::vram::EngineProc> = engines
            .iter()
            .filter_map(|(id, engine)| {
                let pid = engine.child.lock().unwrap().as_ref().and_then(|c| c.id())?;
                let ledger_mb = ledger.entries().iter().find(|e| &e.id == id).map_or(0, |e| e.mb);
                Some(crate::vram::EngineProc { id: id.clone(), pid, ledger_mb, elastic: engine.cfg.elastic })
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Unloads every gated engine that has nothing in flight. Returns the ids.
    pub async fn unload_gated_idle(self: &Arc<Self>) -> Vec<String> {
        let mut freed = Vec::new();
        // Only a game can take the card from a job that was sent directly to the media engine.
        let spare_media = self.gate.as_ref().is_some_and(|gate| gate.sample().games.is_empty()) && self.has_outside_work(MEDIA_ENGINE_ID).await;
        for (id, _, in_flight, _) in self.gated_loaded() {
            if spare_media && id == MEDIA_ENGINE_ID {
                continue;
            }
            if self.gate.as_ref().is_some_and(|gate| gate.config().pressure_shed)
                && self.engine(&id).is_some_and(|engine| engine.cfg.pinned || engine.cfg.cpu_only() || engine.cfg.ledger_mb() == 0)
            {
                continue;
            }
            if in_flight == 0 && self.unload_with(&id, false).await == Unload::Done {
                freed.push(id);
            }
        }
        freed
    }

    /// Makes room for an elastic guest that answered 503 because other programs hold the video memory. Every loaded
    /// model with nothing in flight is unloaded unless it is resident or pinned, warm ones included: the warm keeper
    /// loads each back after `WARM_HOLD`, by which time an idle guest has let go of its own memory. Then the guest's
    /// status is polled until it says it is ready and not busy, for up to `GUEST_ROOM_WAIT`. Returns whether the guest
    /// can be asked again. A guest that stepped aside for any other reason (a game, a busy GPU) gets nothing freed,
    /// because unloading models would not bring it back.
    pub async fn make_room_for_guest(self: &Arc<Self>, id: &str) -> bool {
        let Some(engine) = self.engine(id) else { return false };
        let (true, Some(path)) = (engine.cfg.elastic, engine.cfg.status_path.clone()) else { return false };
        let url = format!("http://127.0.0.1:{}{}", engine.cfg.port, path);
        let Some(first) = self.guest_status(&url).await else { return false };
        if first.ready {
            return true;
        }
        if first.reasons.is_empty() || !first.reasons.iter().all(|r| r.contains("video memory")) {
            return false;
        }
        let victims: Vec<String> = {
            let ledger = self.ledger.lock().unwrap();
            ledger
                .entries()
                .iter()
                .filter(|e| e.id != id && e.in_flight == 0)
                .filter(|e| self.engine(&e.id).is_some_and(|en| !en.cfg.resident && !en.cfg.pinned && !en.cfg.cpu_only()))
                .map(|e| e.id.clone())
                .collect()
        };
        let mut freed = Vec::new();
        for victim in victims {
            if !self.has_outside_work(&victim).await && self.unload_with(&victim, true).await == Unload::Done {
                freed.push(victim);
            }
        }
        if freed.is_empty() {
            return false;
        }
        tracing::info!(guest = %id, models = %freed.join(", "), "unloaded idle models to make room for a guest that stepped aside for video memory");
        let deadline = Instant::now() + GUEST_ROOM_WAIT;
        while Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if self.guest_status(&url).await.is_some_and(|s| s.ready) {
                return true;
            }
        }
        false
    }

    /// An elastic guest's own status answer: whether it can take a request now, and why not when it cannot.
    async fn guest_status(&self, url: &str) -> Option<GuestStatus> {
        let resp = self.http.get(url).timeout(Duration::from_secs(2)).send().await.ok()?;
        let doc = resp.json::<serde_json::Value>().await.ok()?;
        let busy = doc["busy"].as_bool().unwrap_or(false) || doc["ready"].as_bool() == Some(false);
        let reasons = doc["reasons"].as_array().map(|a| a.iter().filter_map(|r| r.as_str().map(String::from)).collect()).unwrap_or_default();
        Some(GuestStatus { ready: !busy, reasons })
    }

    /// Stops every elastic GPU engine that has nothing in flight, returning the ids. A game or a pause means the GPU is
    /// the person's: an elastic guest is always on and outside the ledger, so neither the gated unload nor pressure
    /// shedding reaches it, and its own gate cannot be trusted to recognize every game. The watchdog starts it again
    /// once nothing holds the gate.
    pub async fn unload_elastic_for_hold(self: &Arc<Self>) -> Vec<String> {
        let ids: Vec<String> = {
            let engines = self.engines.read().unwrap();
            engines.iter().filter(|(_, e)| cedes_gpu(&e.cfg) && e.child.lock().unwrap().is_some()).map(|(id, _)| id.clone()).collect()
        };
        let mut freed = Vec::new();
        for id in ids {
            let _admit = self.admit.lock().await;
            {
                let mut ledger = self.ledger.lock().unwrap();
                if ledger.entries().iter().any(|e| e.id == id && e.in_flight > 0) {
                    continue;
                }
                ledger.remove(&id);
            }
            self.kill(&id).await;
            freed.push(id);
        }
        freed
    }

    /// The ids of the always-on engines.
    pub fn resident_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.engines.read().unwrap().values().filter(|e| e.cfg.resident).map(|e| e.cfg.id.clone()).collect();
        ids.sort();
        ids
    }

    /// The ids of the warm engines.
    pub fn warm_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.engines.read().unwrap().values().filter(|e| e.cfg.warm && !e.cfg.resident).map(|e| e.cfg.id.clone()).collect();
        ids.sort();
        ids
    }

    fn hold_warm(&self, id: &str) {
        if self.engine(id).is_some_and(|e| e.cfg.warm) {
            self.warm_hold.lock().unwrap().insert(id.to_string(), Instant::now() + WARM_HOLD);
        }
    }

    fn warm_held(&self, id: &str) -> bool {
        let mut hold = self.warm_hold.lock().unwrap();
        match hold.get(id) {
            Some(until) if Instant::now() < *until => true,
            Some(_) => {
                hold.remove(id);
                false
            }
            None => false,
        }
    }

    fn is_resident(&self, id: &str) -> bool {
        self.engine(id).is_some_and(|e| e.cfg.resident)
    }

    /// The ids of every engine the ledger counts as loaded right now.
    pub fn loaded_ids(&self) -> Vec<String> {
        self.ledger.lock().unwrap().entries().iter().map(|e| e.id.clone()).collect()
    }

    pub fn loaded_entries(&self) -> Vec<Entry> {
        self.ledger.lock().unwrap().entries().to_vec()
    }

    pub fn is_loaded(&self, id: &str) -> bool {
        self.ledger.lock().unwrap().entries().iter().any(|e| e.id == id)
    }

    /// Returns the busy reasons, an empty list for ready, or no reading when the request fails.
    async fn poll_status(&self, port: u16, path: &str) -> Option<Vec<String>> {
        let url = format!("http://127.0.0.1:{port}{path}");
        let resp = self.http.get(url).timeout(Duration::from_secs(2)).send().await.ok()?;
        let doc = resp.json::<serde_json::Value>().await.ok()?;
        let mut reasons = Vec::new();
        if doc["busy"].as_bool() == Some(true) || doc["ready"].as_bool() == Some(false) {
            if let Some(rows) = doc["reasons"].as_array() {
                reasons.extend(rows.iter().filter_map(|r| r.as_str().map(String::from)));
            }
            if reasons.is_empty() {
                reasons.push("stepped aside".to_string());
            }
        }
        Some(reasons)
    }

    fn self_heal_blocked(&self) -> bool {
        self.gate().is_some_and(|gate| gate.media_hold().is_some())
            || self.pressure_status().is_some_and(|s| s.active || !s.draining.is_empty())
    }

    async fn watch_elastic(&self, id: &str) {
        let Some(engine) = self.engine(id) else { return };
        let (true, Some(path)) = (engine.cfg.elastic, engine.cfg.status_path.as_ref()) else { return };
        let run = engine.run.lock().unwrap().clone();
        let same_run = || self.engine(id).is_some_and(|e| Arc::ptr_eq(&run, &e.run.lock().unwrap()));
        let reading = self.poll_status(engine.cfg.port, path).await;
        let delay = Duration::from_secs(engine.cfg.stuck_busy_secs.unwrap_or(180));
        let can_heal = !delay.is_zero() && reading.as_ref().is_some_and(|r| !r.is_empty()) && !self.self_heal_blocked();
        let busy_for = {
            let ledger = self.ledger.lock().unwrap();
            if !ledger.entries().iter().any(|e| e.id == id) || !same_run() {
                return;
            }
            let mut statuses = self.elastic_status.lock().unwrap();
            let status = statuses.entry(id.to_string()).or_default();
            if let Some(reasons) = reading {
                status.yielded = (!reasons.is_empty()).then_some(reasons);
            }
            if !can_heal {
                status.busy_since = None;
                return;
            }
            let busy_for = status.busy_since.get_or_insert_with(Instant::now).elapsed();
            if busy_for < delay || status.last_self_heal.is_some_and(|(at, _)| at.elapsed() < SELF_HEAL_COOLDOWN) {
                return;
            }
            busy_for
        };

        let _admit = self.admit.lock().await;
        let blocked = self.self_heal_blocked();
        let reasons = {
            let mut ledger = self.ledger.lock().unwrap();
            let Some(entry) = ledger.get_mut(id) else { return };
            if entry.draining || !same_run() {
                return;
            }
            let mut statuses = self.elastic_status.lock().unwrap();
            let status = statuses.get_mut(id).unwrap();
            if blocked {
                status.busy_since = None;
                return;
            }
            // A lease can arrive without the admit lock, so the check and removal share the ledger lock.
            if entry.in_flight > 0 {
                return;
            }
            ledger.remove(id);
            status.last_self_heal = Some((Instant::now(), crate::usage::now_secs()));
            status.self_heals += 1;
            status.yielded.take().unwrap_or_default()
        };
        tracing::info!(model = %id, busy_secs = busy_for.as_secs(), reasons = %reasons.join(", "), "restarting an elastic engine that stayed busy");
        self.kill(id).await;
    }

    /// Frees an engine whose process has exited, so the next request (or the watchdog) starts it fresh.
    async fn reap_if_exited(self: &Arc<Self>, id: &str) {
        let exited = {
            let Some(engine) = self.engine(id) else { return };
            let mut guard = engine.child.lock().unwrap();
            matches!(guard.as_mut().map(|c| c.try_wait()), Some(Ok(Some(_))))
        };
        if exited && self.is_loaded(id) {
            tracing::warn!(model = %id, "the engine process exited; freeing its memory");
            self.report_dead(id).await;
        }
    }

    pub fn role_names(&self) -> Vec<(String, Vec<String>)> {
        let mut roles: Vec<_> = self.roles.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        roles.sort();
        roles
    }

    pub fn model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.engines.read().unwrap().keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn engine_config(&self, id: &str) -> Option<EngineConfig> {
        self.engine(id).map(|e| e.cfg.clone())
    }

    fn engine(&self, id: &str) -> Option<Arc<Engine>> {
        self.engines.read().unwrap().get(id).cloned()
    }

    /// True when an engine already runs the same weights file, whatever it is called, so one model is never loaded twice.
    fn already_serves(&self, cfg: &EngineConfig) -> bool {
        let Some(model) = cfg.args.windows(2).find(|w| w[0] == "-m" || w[0] == "--model").map(|w| w[1].clone()) else {
            return false;
        };
        self.engines.read().unwrap().values().any(|e| e.cfg.args.contains(&model))
    }

    /// Gives an engine that is not running new settings (the media engine's flags change with how much of the machine it may
    /// take), so the next start uses them. Refused (false) while the engine runs or when its id, port or memory differ.
    pub async fn reconfigure(self: &Arc<Self>, cfg: EngineConfig) -> bool {
        let _admit = self.admit.lock().await;
        if self.is_loaded(&cfg.id) {
            return false;
        }
        let mut ledger = self.ledger.lock().unwrap();
        let mut engines = self.engines.write().unwrap();
        let Some(old) = engines.get(&cfg.id) else { return false };
        if old.cfg.port != cfg.port || old.cfg.memory_mb != cfg.memory_mb || old.child.lock().unwrap().is_some() {
            return false;
        }
        engines.insert(cfg.id.clone(), Arc::new(Engine { cfg: always_on(cfg, &self.warm_names), load_lock: tokio::sync::Mutex::new(()), child: Mutex::new(None), run: Mutex::new(Arc::new(tokio::sync::watch::channel(false).0)) }));
        self.validate_memory_for(&mut ledger, &engines);
        true
    }

    /// Makes a new engine servable without a restart. Returns false when the id or port is already taken.
    pub fn register(&self, cfg: EngineConfig) -> bool {
        let mut ledger = self.ledger.lock().unwrap();
        let mut engines = self.engines.write().unwrap();
        if engines.contains_key(&cfg.id) || engines.values().any(|e| e.cfg.port == cfg.port) {
            return false;
        }
        engines.insert(cfg.id.clone(), Arc::new(Engine { cfg: always_on(cfg, &self.warm_names), load_lock: tokio::sync::Mutex::new(()), child: Mutex::new(None), run: Mutex::new(Arc::new(tokio::sync::watch::channel(false).0)) }));
        self.validate_memory_for(&mut ledger, &engines);
        true
    }

    /// Registers every installed catalog model that has a `[register.<kind>]` template and is not served yet.
    /// Returns the ids it added. Safe to call again: a model that is already an engine is left alone.
    pub fn register_installed(&self) -> Vec<String> {
        let Ok(lock) = crate::installer::ModelLock::load(&self.data_dir) else {
            return Vec::new();
        };
        let catalog = cogitator_core::catalog::Catalog::for_data(&self.data_dir);
        let mut added = Vec::new();
        for entry in &catalog.models {
            if self.engine(&entry.id).is_some() {
                continue;
            }
            let used: Vec<u16> = self.engines.read().unwrap().values().map(|e| e.cfg.port).collect();
            if let Some(cfg) = crate::registration::engine_for(&self.templates, self.port_base, &used, entry, &lock.models)
                && !self.already_serves(&cfg)
                && self.register(cfg)
            {
                tracing::info!(model = %entry.id, "registered an installed model as an engine");
                added.push(entry.id.clone());
            }
        }
        added
    }

    /// Reports whether a request for `name` could be served right now, without loading or evicting anything.
    pub fn probe(&self, name: &str, class: Class) -> Probe {
        for id in self.candidates(name) {
            let Some(engine) = self.engine(&id) else { continue };
            let cfg = &engine.cfg;
            if self.gate_refusal(cfg, class, self.is_loaded(&id)).is_some() {
                continue;
            }
            let ledger = self.ledger.lock().unwrap();
            match ledger.entries().iter().find(|e| e.id == id) {
                Some(e) if e.in_flight == 0 && !e.draining => return Probe::Idle(id),
                Some(_) => continue,
                None => {
                    let admit = ledger.plan_for(&id, cfg.ledger_mb(), cfg.priority, class);
                    let ok = match class {
                        Class::Low => admit == Admission::Fits,
                        Class::Normal | Class::Interactive => admit != Admission::NoCapacity,
                    };
                    if ok {
                        return Probe::Loadable(id);
                    }
                }
            }
        }
        Probe::Busy
    }

    pub(crate) fn is_loading(&self, id: &str) -> bool {
        self.engine(id).is_some_and(|engine| engine.load_lock.try_lock().is_err())
    }

    pub(crate) fn share_availability(&self, id: &str, class: Class) -> ShareAvailability {
        use ShareAvailability::*;
        let Some(engine) = self.engine(id) else { return Unavailable };
        let cfg = &engine.cfg;
        if self.yield_reasons(id).is_some() || self.gate_refusal(cfg, class, self.is_loaded(id)).is_some() {
            return Busy;
        }
        if engine.load_lock.try_lock().is_err() {
            return Loading;
        }
        let ledger = self.ledger.lock().unwrap();
        if let Some(entry) = ledger.entries().iter().find(|entry| entry.id == id) {
            return if entry.draining { Busy } else if entry.in_flight > 0 { Working } else { Ready };
        }
        let reclaim = self.measured_shortfall(cfg);
        let plan = ledger.plan_reclaiming(id, cfg.ledger_mb(), cfg.priority, class, reclaim);
        // Low admission ignores measured shortfall, but load defers if reclaiming it would evict an engine.
        if class == Class::Low
            && reclaim > 0
            && matches!(
                ledger.plan_reclaiming(id, cfg.ledger_mb(), cfg.priority, Class::Normal, reclaim),
                Admission::Evict(_)
            )
        {
            return Busy;
        }
        match plan {
            Admission::Fits | Admission::Evict(_) => Ready,
            _ => Busy,
        }
    }

    pub fn view(&self) -> LedgerView {
        let now = self.now_ms();
        // This locks the ledger while it is worked out, so read it before taking the ledger lock.
        let memory_lease::Lending { leases, restoring, lendable_mb } = self.lending();
        let ledger = self.ledger.lock().unwrap();
        let engines = self.engines.read().unwrap();
        let elastic_status = self.elastic_status.lock().unwrap();
        let mut ids: Vec<&String> = engines.keys().collect();
        ids.sort();
        let models = ids
            .into_iter()
            .map(|id| {
                let cfg = &engines[id].cfg;
                let status = elastic_status.get(id);
                let yielded = status.and_then(|s| s.yielded.clone());
                let self_healed_at = status.and_then(|s| s.last_self_heal.map(|(_, at)| at));
                let self_heals = status.map_or(0, |s| s.self_heals);
                match ledger.entries().iter().find(|e| &e.id == id) {
                    Some(e) => ModelState {
                        id: id.clone(),
                        state: if e.in_flight > 0 { "busy" } else { "ready" },
                        memory_mb: e.mb,
                        in_flight: e.in_flight,
                        draining: e.draining,
                        priority: cfg.priority,
                        idle_ttl_secs: cfg.idle_ttl_secs,
                        resident: cfg.resident,
                        warm: cfg.warm,
                        waiting_reason: None,
                        elastic: cfg.elastic,
                        yielded,
                        self_healed_at,
                        self_heals,
                        unloads_in_secs: (e.in_flight == 0 && !cfg.resident && !cfg.warm)
                            .then(|| (cfg.idle_ttl_secs * 1000).saturating_sub(now.saturating_sub(e.last_used)).div_ceil(1000)),
                        idle_secs: (e.in_flight == 0).then(|| now.saturating_sub(e.last_used) / 1000),
                        last_served: self.usage.last_served(id),
                    },
                    None => ModelState {
                        id: id.clone(),
                        state: "installed",
                        memory_mb: cfg.memory_mb,
                        in_flight: 0,
                        draining: false,
                        priority: cfg.priority,
                        idle_ttl_secs: cfg.idle_ttl_secs,
                        resident: cfg.resident,
                        warm: cfg.warm,
                        waiting_reason: self.warm_waiting.lock().unwrap().get(id).cloned(),
                        elastic: cfg.elastic,
                        yielded,
                        self_healed_at,
                        self_heals,
                        unloads_in_secs: None,
                        idle_secs: None,
                        last_served: self.usage.last_served(id),
                    },
                }
            })
            .collect();
        LedgerView {
            budget_mb: ledger.budget_mb(), used_mb: ledger.used_mb(), free_mb: ledger.free_mb(),
            residents_mb: ledger.residents_mb(), reserved_mb: ledger.reserved_mb(), leased_mb: ledger.leased_mb(),
            leases, restoring, lendable_mb,
            warm_unfit: Self::warm_unfit(&engines, ledger.residents_mb(), ledger.budget_mb()),
            platform: crate::platform::detect(), models,
        }
    }

    pub fn is_busy(&self, id: &str) -> bool {
        let ledger = self.ledger.lock().unwrap();
        ledger.entries().iter().any(|e| e.id == id && e.in_flight > 0)
    }

    fn try_lease(self: &Arc<Self>, id: &str, class: Class) -> Result<Option<Lease>, LoadError> {
        let now = self.now_ms();
        let mut ledger = self.ledger.lock().unwrap();
        let Some(e) = ledger.get_mut(id) else { return Ok(None) };
        if e.draining {
            return Err(LoadError::Preempted(self.preempt_drain_secs.max(1)));
        }
        let engine = self.engine(id).ok_or(LoadError::NotFound)?;
        e.in_flight += 1;
        e.interactive_in_flight += u32::from(class == Class::Interactive);
        e.last_used = now;
        self.usage.touch(id);
        Ok(Some(Lease { manager: self.clone(), id: id.to_string(), port: engine.cfg.port, class, run: engine.run.lock().unwrap().clone() }))
    }

    /// Serves a name from the first candidate that can take the request, and says which one it was.
    pub async fn ensure_any(self: &Arc<Self>, name: &str, class: Class) -> Result<(Lease, String), LoadError> {
        self.ensure_any_except(name, class, &[]).await
    }

    /// Like `ensure_any`, but never tries the models in `skip` (ones that just failed this request).
    pub async fn ensure_any_except(self: &Arc<Self>, name: &str, class: Class, skip: &[String]) -> Result<(Lease, String), LoadError> {
        self.ensure_candidates_except(&self.candidates(name), class, skip).await
    }

    pub(crate) async fn ensure_candidates_except(self: &Arc<Self>, chain: &[String], class: Class, skip: &[String]) -> Result<(Lease, String), LoadError> {
        let mut worst: Option<LoadError> = None;
        for id in chain.iter().filter(|id| !skip.contains(id)) {
            match self.ensure_loaded(id, class).await {
                Ok(lease) => return Ok((lease, id.clone())),
                Err(e) => {
                    tracing::warn!(model = %id, error = %e, "candidate could not serve, trying the next");
                    let rank = |e: &LoadError| match e {
                        LoadError::Preempted(_) => 5,
                        LoadError::GateClosed(_) => 4,
                        LoadError::Deferred => 3,
                        LoadError::NoCapacity => 2,
                        LoadError::StartFailed(_) => 1,
                        LoadError::NotFound => 0,
                    };
                    if worst.as_ref().is_none_or(|w| rank(&e) > rank(w)) {
                        worst = Some(e);
                    }
                }
            }
        }
        Err(worst.unwrap_or(LoadError::NotFound))
    }

    /// As `gate_refusal`, but when the refusal is a lack of video memory and `[gate] yield_urls` names servers outside
    /// Cogitator that hold models in it, asks them to unload and looks again for a few seconds before refusing. A
    /// background caller evicts nothing, so it never triggers the ask.
    async fn gate_refusal_yielding(&self, cfg: &EngineConfig, class: Class, loaded: bool) -> Option<String> {
        let mut why = self.gate_refusal(cfg, class, loaded)?;
        if class == Class::Low || !(why.contains("of video memory is free") || why.starts_with("video memory pressure:")) || !self.ask_outsiders_to_yield().await {
            return Some(why);
        }
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            match self.gate_refusal(cfg, class, loaded) {
                None => return None,
                Some(w) => why = w,
            }
        }
        Some(why)
    }

    /// POSTs each `[gate] yield_urls` entry (at most once every 15 s) and reports whether any answered with success.
    async fn ask_outsiders_to_yield(&self) -> bool {
        let Some(gate) = self.gate.as_ref() else { return false };
        let urls = &gate.config().yield_urls;
        if urls.is_empty() {
            return false;
        }
        let mut any = false;
        for url in urls {
            {
                let mut last = self.last_yield_ask.lock().unwrap();
                if last.get(url).is_some_and(|at| at.elapsed() < Duration::from_secs(15)) {
                    continue;
                }
                last.insert(url.clone(), Instant::now());
            }
            match self.http.post(url).timeout(Duration::from_secs(3)).send().await {
                Ok(r) if r.status().is_success() => {
                    tracing::info!(%url, "asked a server outside Cogitator to free its video memory");
                    any = true;
                }
                Ok(r) => tracing::warn!(%url, status = %r.status(), "a server outside Cogitator would not free its video memory"),
                Err(e) => tracing::debug!(%url, error = %e, "a server outside Cogitator did not answer the request to free video memory"),
            }
        }
        any
    }

    /// Loads on demand; interactive callers may drain automated work to make room.
    pub async fn ensure_loaded(self: &Arc<Self>, id: &str, class: Class) -> Result<Lease, LoadError> {
        let engine = self.engine(id).ok_or(LoadError::NotFound)?;
        if class != Class::Low {
            // Someone is asking for this model, so the hold from a manual unload is over.
            self.warm_hold.lock().unwrap().remove(id);
        }
        if let Some(why) = self.gate_refusal_yielding(&engine.cfg, class, self.is_loaded(id)).await {
            return Err(LoadError::GateClosed(why));
        }
        if self.ledger.lock().unwrap().entries().iter().any(|e| e.id == id && e.draining) {
            return Err(LoadError::Preempted(self.preempt_drain_secs.max(1)));
        }
        let manager = self.clone();
        let id = id.to_string();
        // Admission must finish even when the waiting client disconnects during a drain.
        let context = crate::jobs::current();
        tokio::spawn(crate::jobs::CONTEXT.scope(context, async move { manager.load(&id, class, true).await })).await.map_err(|e| LoadError::StartFailed(e.to_string()))?
    }

    /// `may_evict` is false for a restore after a lease, which uses only free memory.
    async fn load(self: &Arc<Self>, id: &str, class: Class, may_evict: bool) -> Result<Lease, LoadError> {
        let engine = self.engine(id).ok_or(LoadError::NotFound)?;
        let _own = engine.load_lock.lock().await;
        if let Some(lease) = self.try_lease(id, class)? {
            return Ok(lease);
        }
        let _admit = self.admit.lock().await;
        if let Some(lease) = self.try_lease(id, class)? {
            return Ok(lease);
        }
        // A lease requested while a restore waited its turn goes first, and an engine unloaded by hand in the meantime
        // stays down.
        if !may_evict && (self.lease_waiting.load(std::sync::atomic::Ordering::SeqCst) > 0 || !self.lease_queued(id)) {
            return Err(LoadError::Deferred);
        }
        let refusal = if may_evict { self.gate_refusal_yielding(&engine.cfg, class, false).await } else { self.gate_refusal(&engine.cfg, class, false) };
        if let Some(why) = refusal {
            return Err(LoadError::GateClosed(why));
        }
        let mut job = self.start_job(crate::jobs::Kind::ModelLoad, None, Some(id), "load model");
        if let Some(job) = &job {
            job.log.progress(&job.local_id, "The model is starting.");
        }
        let outside_work = id != MEDIA_ENGINE_ID && self.has_outside_work(MEDIA_ENGINE_ID).await;
        let victims = {
            let mut ledger = self.ledger.lock().unwrap();
            let planning_class = if class == Class::Low { Class::Normal } else { class };
            let reclaim = self.measured_shortfall(&engine.cfg);
            // When planning room, a media engine working through jobs sent to it directly counts as serving a person.
            let held = outside_work && ledger.get_mut(MEDIA_ENGINE_ID).map(|e| {
                e.in_flight += 1;
                e.interactive_in_flight += 1;
            }).is_some();
            let plan = ledger.plan_reclaiming(id, engine.cfg.ledger_mb(), engine.cfg.priority, planning_class, reclaim);
            if held && let Some(e) = ledger.get_mut(MEDIA_ENGINE_ID) {
                e.in_flight -= 1;
                e.interactive_in_flight -= 1;
            }
            let victims = match plan {
                Admission::Fits => Vec::new(),
                Admission::Evict(_) if class == Class::Low || !may_evict => {
                    if let Some(job) = &mut job {
                        let _ = job.finish(crate::jobs::State::Failed, "deferred");
                    }
                    return Err(LoadError::Deferred);
                }
                Admission::Evict(v) => v,
                Admission::NoCapacity => {
                    if let Some(job) = &mut job {
                        let _ = job.finish(crate::jobs::State::Failed, "no_capacity");
                    }
                    return Err(LoadError::NoCapacity);
                }
            };
            for v in &victims {
                ledger.get_mut(v).unwrap().draining = true;
            }
            victims
        };
        let deadline = Instant::now() + Duration::from_secs(self.preempt_drain_secs);
        let load_context = job.as_ref().map_or_else(crate::jobs::current, crate::jobs::Guard::context);
        let load_context = &load_context;
        futures_util::future::join_all(victims.iter().map(|v| async move {
            while self.is_busy(v) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            {
                let mut ledger = self.ledger.lock().unwrap();
                if let Some(victim) = self.engine(v) {
                    victim.run.lock().unwrap().send_replace(true);
                }
                ledger.remove(v);
            }
            tracing::info!(model = %v, "unloading a victim for admission");
            crate::jobs::CONTEXT.scope(load_context.clone(), self.kill(v)).await;
        })).await;
        let run = Arc::new(tokio::sync::watch::channel(false).0);
        {
            let mut ledger = self.ledger.lock().unwrap();
            *engine.run.lock().unwrap() = run.clone();
            ledger.add(Entry {
                id: id.to_string(),
                mb: engine.cfg.ledger_mb(),
                priority: engine.cfg.priority,
                last_used: self.now_ms(),
                in_flight: 1,
                interactive_in_flight: u32::from(class == Class::Interactive),
                resident: engine.cfg.resident,
                warm: engine.cfg.warm,
                draining: false,
            });
        }
        match self.spawn_and_wait(&engine).await {
            Ok(()) => {
                if let Some(job) = &mut job
                    && let Err(error) = job.finish(crate::jobs::State::Done, "loaded")
                {
                    crate::jobs::warn_unavailable(&error);
                }
                self.usage.touch(id);
                self.lease_forget(id);
                Ok(Lease { manager: self.clone(), id: id.to_string(), port: engine.cfg.port, class, run })
            }
            Err(e) => {
                if let Some(job) = &mut job
                    && let Err(error) = job.finish(crate::jobs::State::Failed, "load_failed")
                {
                    crate::jobs::warn_unavailable(&error);
                }
                self.ledger.lock().unwrap().remove(id);
                self.kill(id).await;
                Err(e)
            }
        }
    }

    async fn spawn_and_wait(&self, engine: &Engine) -> Result<(), LoadError> {
        let cfg = &engine.cfg;
        let port = cfg.port.to_string();
        let args: Vec<String> = cfg.args.iter().map(|a| a.replace("${PORT}", &port)).collect();
        let log_dir = self.data_dir.join("logs");
        std::fs::create_dir_all(&log_dir).map_err(|e| LoadError::StartFailed(e.to_string()))?;
        // Keep the previous start's log: a start that timed out is the one worth reading later.
        let log_path = log_dir.join(format!("{}.log", cfg.id));
        let _ = std::fs::rename(&log_path, log_dir.join(format!("{}.prev.log", cfg.id)));
        let log = std::fs::File::create(&log_path).map_err(|e| LoadError::StartFailed(e.to_string()))?;
        let log_err = log.try_clone().map_err(|e| LoadError::StartFailed(e.to_string()))?;

        let mut cmd = Command::new(&cfg.command);
        if let Some(dir) = &cfg.cwd {
            cmd.current_dir(dir);
        }
        for file in &cfg.env_files {
            for (k, v) in read_env_file(file) {
                cmd.env(k, v);
            }
        }
        for (k, v) in &cfg.env {
            cmd.env(k, v.replace("${PORT}", &port));
        }
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err))
            .kill_on_drop(true);
        // No window, and below-normal priority so an engine loading or running never starves the desktop.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000 | 0x0000_4000);
        let child = cmd.spawn().map_err(|e| LoadError::StartFailed(e.to_string()))?;
        // The service is in the job itself, so the child already is; this only covers a service that could not join.
        #[cfg(windows)]
        if let Some(handle) = child.raw_handle()
            && let Err(code) = crate::jobobject::adopt(handle as usize)
            && code != 5
        {
            tracing::warn!(model = %cfg.id, code, "could not tie the engine to the service; a crash may leave it running");
        }
        if let Some(pid) = child.id() {
            crate::stale::record(&self.data_dir, &cfg.id, pid, &cfg.command.to_string_lossy());
        }
        *engine.child.lock().unwrap() = Some(child);

        let url = format!("http://127.0.0.1:{}{}", cfg.port, cfg.health_path);
        let deadline = Instant::now() + Duration::from_secs(cfg.startup_timeout_secs);
        loop {
            if let Ok(resp) = self.http.get(&url).timeout(Duration::from_secs(2)).send().await
                && resp.status().is_success()
            {
                return Ok(());
            }
            let exited = {
                let mut guard = engine.child.lock().unwrap();
                match guard.as_mut().map(|c| c.try_wait()) {
                    Some(Ok(Some(status))) => Some(status.to_string()),
                    _ => None,
                }
            };
            if let Some(status) = exited {
                return Err(LoadError::StartFailed(format!("process exited ({status})")));
            }
            if Instant::now() >= deadline {
                return Err(LoadError::StartFailed("health check timed out".into()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Called when an engine that the ledger says is running stops answering (it crashed or was killed).
    /// Frees its memory so the next request starts it again.
    pub async fn report_dead(self: &Arc<Self>, id: &str) {
        let _admit = self.admit.lock().await;
        self.ledger.lock().unwrap().remove(id);
        self.kill(id).await;
    }

    async fn kill(&self, id: &str) {
        if let Some(status) = self.elastic_status.lock().unwrap().get_mut(id) {
            status.yielded = None;
            status.busy_since = None;
        }
        let child = self.engine(id).and_then(|e| e.child.lock().unwrap().take());
        if let Some(mut c) = child {
            let mut job = self.jobs().and_then(|log| log.begin(crate::jobs::Kind::ModelEvict, None, Some(id), "evict model")).ok();
            if let Some(job) = &job {
                let _ = job.running();
            }
            let result = c.kill().await;
            if let Some(job) = &mut job {
                if job.finish(if result.is_ok() { crate::jobs::State::Done } else { crate::jobs::State::Failed }, if result.is_ok() { "evicted" } else { "eviction_failed" }).is_err() {
                    tracing::error!("The job log could not record an eviction.");
                }
            } else {
                tracing::error!("The job log could not record an eviction.");
            }
        }
        crate::stale::forget(&self.data_dir, id);
    }

    /// Restarts the idle clock of a media engine that is due to unload but is still working through jobs sent to it
    /// directly.
    async fn keep_outside_work_fresh(&self) {
        let now = self.now_ms();
        let ttl = self.engine(MEDIA_ENGINE_ID).map_or(0, |e| e.cfg.idle_ttl_secs) * 1000;
        let due = self.ledger.lock().unwrap().entries().iter().any(|e| e.id == MEDIA_ENGINE_ID && e.in_flight == 0 && now.saturating_sub(e.last_used) >= ttl);
        if due
            && self.has_outside_work(MEDIA_ENGINE_ID).await
            && let Some(entry) = self.ledger.lock().unwrap().get_mut(MEDIA_ENGINE_ID)
        {
            entry.last_used = now;
        }
    }

    /// Unloads models that have been idle longer than their time-to-live.
    pub async fn sweep_idle(self: &Arc<Self>) {
        let _admit = self.admit.lock().await;
        self.keep_outside_work_fresh().await;
        let now = self.now_ms();
        let expired: Vec<String> = {
            let mut ledger = self.ledger.lock().unwrap();
            let ids: Vec<String> = ledger
                .entries()
                .iter()
                .filter(|e| {
                    let engine = self.engine(&e.id);
                    if e.draining || engine.as_ref().is_some_and(|en| en.cfg.resident || en.cfg.warm) {
                        return false;
                    }
                    let ttl = engine.map_or(0, |en| en.cfg.idle_ttl_secs) * 1000;
                    e.in_flight == 0 && now.saturating_sub(e.last_used) >= ttl
                })
                .map(|e| e.id.clone())
                .collect();
            for id in &ids {
                ledger.remove(id);
            }
            ids
        };
        for id in expired {
            tracing::info!(model = %id, "unloading idle model");
            self.kill(&id).await;
        }
    }

    /// Unloads one model now; a model with requests in flight is refused.
    pub async fn unload(self: &Arc<Self>, id: &str) -> Unload {
        self.unload_with(id, true).await
    }

    /// `hold` keeps the warm keeper from loading a warm engine again for a while: right after a person's unload, but not
    /// after the load gate's own (which lifts by itself).
    async fn unload_with(self: &Arc<Self>, id: &str, hold: bool) -> Unload {
        if self.is_resident(id) {
            return Unload::Resident;
        }
        let _admit = self.admit.lock().await;
        // Unloading by hand also keeps the engine from being brought back after a lease, whether or not it was loaded.
        let was_queued = hold && self.lease_forget(id);
        {
            let mut ledger = self.ledger.lock().unwrap();
            match ledger.entries().iter().find(|e| e.id == id) {
                None => {
                    // A warm engine that a lease had unloaded stays down as long as one unloaded while running.
                    if was_queued {
                        self.hold_warm(id);
                    }
                    return Unload::NotLoaded;
                }
                Some(e) if e.in_flight > 0 => return Unload::Busy,
                Some(_) => {}
            }
            ledger.remove(id);
        }
        if hold {
            tracing::info!(model = %id, "unloaded by the owner");
            self.hold_warm(id);
        } else {
            tracing::info!(model = %id, "unloaded by the load gate");
        }
        self.kill(id).await;
        Unload::Done
    }

    /// Frees everything now, the manual yield. Models in flight are left alone.
    pub async fn yield_all(self: &Arc<Self>) -> Vec<String> {
        let _admit = self.admit.lock().await;
        let ids: Vec<String> = {
            let mut ledger = self.ledger.lock().unwrap();
            let ids: Vec<String> = ledger
                .entries()
                .iter()
                .filter(|e| e.in_flight == 0 && !self.engine(&e.id).is_some_and(|en| en.cfg.resident))
                .map(|e| e.id.clone())
                .collect();
            for id in &ids {
                ledger.remove(id);
            }
            ids
        };
        for id in self.lease_forget_all() {
            self.hold_warm(&id);
        }
        for id in &ids {
            self.hold_warm(id);
            self.kill(id).await;
        }
        ids
    }

    pub async fn shutdown(self: &Arc<Self>) {
        let _admit = self.admit.lock().await;
        let ids = self.model_ids();
        for id in ids {
            self.ledger.lock().unwrap().remove(&id);
            self.kill(&id).await;
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }
}

pub fn spawn_idle_sweeper(manager: Arc<Manager>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            manager.sweep_idle().await;
            manager.usage().flush_if_due(Duration::from_secs(60));
        }
    });
}

fn warm_wait_reason(error: &LoadError) -> Option<String> {
    match error {
        LoadError::NoCapacity => Some("not enough memory; the keeper never evicts".into()),
        LoadError::Deferred => Some("needs another engine evicted; the keeper never evicts".into()),
        LoadError::GateClosed(reason) => Some(format!("load gate is closed: {reason}")),
        LoadError::Preempted(_) => Some("preempted by an interactive request".into()),
        _ => None,
    }
}

/// Keeps the warm engines loaded: whenever one is not and nothing stops it, it loads as a background caller, which
/// takes free memory but never evicts anything. A newcomer's eviction therefore sticks until the memory is free again,
/// and the engine comes back without anyone asking.
pub fn spawn_warm_keeper(manager: Arc<Manager>) {
    tokio::spawn(async move {
        let mut wait: HashMap<String, u64> = HashMap::new();
        let mut next_try: HashMap<String, Instant> = HashMap::new();
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tick.tick().await;
            for id in manager.warm_ids() {
                manager.reap_if_exited(&id).await;
                if manager.is_loaded(&id) {
                    wait.remove(&id);
                    manager.warm_waiting.lock().unwrap().remove(&id);
                    continue;
                }
                if manager.warm_held(&id) || manager.lease_holds_back(&id) || next_try.get(&id).is_some_and(|t| Instant::now() < *t) {
                    continue;
                }
                match manager.ensure_loaded(&id, Class::Low).await {
                    Ok(lease) => {
                        drop(lease);
                        tracing::info!(model = %id, "warm engine is back");
                        wait.remove(&id);
                        manager.warm_waiting.lock().unwrap().remove(&id);
                    }
                    Err(e) if warm_wait_reason(&e).is_some() => {
                        let reason = warm_wait_reason(&e).unwrap();
                        if manager.warm_waiting.lock().unwrap().insert(id.clone(), reason.clone()).as_ref() != Some(&reason) {
                            tracing::info!(model = %id, %reason, "warm engine waits");
                        }
                    }
                    Err(e) => {
                        manager.warm_waiting.lock().unwrap().remove(&id);
                        let secs = wait.entry(id.clone()).or_insert(5);
                        tracing::warn!(model = %id, error = %e, retry_in_secs = *secs, "warm engine did not start");
                        next_try.insert(id.clone(), Instant::now() + Duration::from_secs(*secs));
                        *secs = (*secs * 2).min(300);
                    }
                }
            }
        }
    });
}

fn resident_refusal_is_due(refusals: &mut HashMap<String, (String, Instant)>, id: &str, reason: &str, now: Instant) -> bool {
    if refusals.get(id).is_some_and(|(last, at)| last == reason && now.duration_since(*at) < RESIDENT_REFUSAL_REMINDER) {
        return false;
    }
    refusals.insert(id.to_string(), (reason.to_string(), now));
    true
}

/// Restarts always-on engines after an exit or a stuck busy spell, backing off after a startup failure.
pub fn spawn_resident_watchdog(manager: Arc<Manager>) {
    tokio::spawn(async move {
        let mut wait: HashMap<String, u64> = HashMap::new();
        let mut next_try: HashMap<String, Instant> = HashMap::new();
        let mut refusals = HashMap::new();
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tick.tick().await;
            for id in manager.resident_ids() {
                manager.reap_if_exited(&id).await;
                if manager.is_loaded(&id) {
                    wait.remove(&id);
                    next_try.remove(&id);
                    refusals.remove(&id);
                    manager.watch_elastic(&id).await;
                    continue;
                }
                if manager.lease_holds_back(&id) || next_try.get(&id).is_some_and(|t| Instant::now() < *t) {
                    continue;
                }
                match manager.ensure_loaded(&id, Class::Normal).await {
                    Ok(lease) => {
                        drop(lease);
                        tracing::info!(model = %id, "always-on engine is up");
                        wait.remove(&id);
                        next_try.remove(&id);
                        refusals.remove(&id);
                    }
                    Err(e @ (LoadError::GateClosed(_) | LoadError::Preempted(_))) => {
                        let reason = e.to_string();
                        if resident_refusal_is_due(&mut refusals, &id, &reason, Instant::now()) {
                            tracing::info!(model = %id, %reason, "always-on engine is waiting to load");
                        }
                    }
                    Err(e) => {
                        let secs = wait.entry(id.clone()).or_insert(5);
                        tracing::warn!(model = %id, error = %e, retry_in_secs = *secs, "always-on engine did not start");
                        next_try.insert(id.clone(), Instant::now() + Duration::from_secs(*secs));
                        *secs = (*secs * 2).min(300);
                    }
                }
            }
        }
    });
}

/// The KEY=VALUE pairs of an env file: `#` lines and anything that is not `KEY=VALUE` are skipped, and a file that
/// is missing or unreadable is empty. Values are used as written, never logged.
fn read_env_file(path: &std::path::Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with('#') {
                return None;
            }
            let (k, v) = line.split_once('=')?;
            let k = k.trim();
            (!k.is_empty() && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')).then(|| (k.to_string(), v.trim().to_string()))
        })
        .collect()
}

/// Watches the load gate: unloads idle gated engines while a game runs or video memory is short, and tells the person
/// what is still loaded when they come back to the machine.
pub fn spawn_gate_watch(manager: Arc<Manager>) {
    let Some(gate) = manager.gate().cloned() else { return };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut present = false;
        let mut told: HashSet<String> = HashSet::new();
        let mut pressure_was_active = false;
        let mut last_pressure_toast: Option<Instant> = None;
        loop {
            tick.tick().await;
            // A pause, a game, or free memory under the headroom still unloads idle gated engines at once; pressure
            // shedding adds the held-and-budgeted shedding of every other engine on top of it.
            if let Some(why) = gate.forces_unload() {
                let freed = manager.unload_gated_idle().await;
                if !freed.is_empty() {
                    tracing::info!(%why, models = %freed.join(", "), "the load gate unloaded idle engines");
                }
            }
            if let Some(why) = gate.media_hold() {
                let freed = manager.unload_elastic_for_hold().await;
                if !freed.is_empty() {
                    tracing::info!(%why, models = %freed.join(", "), "the load gate stopped elastic engines");
                }
            }
            if gate.config().pressure_shed {
                manager.shed_pressure().await;
                if gate.config().notify
                    && let Some(status) = manager.pressure_status()
                    && let Some((title, body)) = pressure_notice(&status, &mut told, &mut pressure_was_active)
                    && last_pressure_toast.is_none_or(|at| at.elapsed() >= Duration::from_secs(60))
                {
                    crate::notify::toast(title, &body);
                    last_pressure_toast = Some(Instant::now());
                }
            }
            let now_present = gate.sample().idle_secs < gate.config().idle_secs;
            if now_present && !present && gate.config().notify {
                let held = manager.gated_loaded();
                if !held.is_empty() {
                    crate::notify::toast("Cogitator is still using the GPU", &return_notice(&held, gate.config().idle_secs));
                }
            }
            present = now_present;
        }
    });
}

/// The notice for a change in memory pressure: engines newly shed, or the pressure ending. `told` holds the engines
/// already announced during this spell of pressure and `was_active` the last state seen; both are updated here.
fn pressure_notice(status: &crate::gate::PressureStatus, told: &mut HashSet<String>, was_active: &mut bool) -> Option<(&'static str, String)> {
    let fresh: Vec<&String> = status.shedding.iter().filter(|id| !told.contains(*id)).collect();
    let notice = if !fresh.is_empty() {
        let names = fresh.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(", ");
        let held = status.external_mb.map(|mb| format!(" Other programs hold {:.1} GB.", mb as f64 / 1024.0)).unwrap_or_default();
        told.extend(fresh.into_iter().cloned());
        Some(("Cogitator is freeing video memory", format!("{names} is being unloaded so your other programs keep their memory.{held} Requests go to another machine when a backup is set up.")))
    } else if *was_active && !status.active && status.shedding.is_empty() {
        told.clear();
        Some(("Cogitator has its video memory back", "The pressure is over. Engines load again on demand.".to_string()))
    } else {
        None
    };
    if !status.active && status.shedding.is_empty() {
        told.clear();
    }
    *was_active = status.active;
    notice
}

/// What is still loaded and when it lets go, for the notice shown on return.
fn return_notice(held: &[(String, u64, u32, Option<u64>)], away_secs: u64) -> String {
    let mut lines: Vec<String> = held
        .iter()
        .map(|(id, mb, in_flight, left)| match (in_flight, left) {
            (0, Some(secs)) => format!("{id} ({:.1} GB) is idle and releases in about {}.", *mb as f64 / 1024.0, duration_words(*secs)),
            _ => format!("{id} ({:.1} GB) is answering a request and releases {} after it finishes.", *mb as f64 / 1024.0, "shortly"),
        })
        .collect();
    lines.push(format!("Nothing new loads until the machine has been quiet for {}.", duration_words(away_secs)));
    lines.join(" ")
}

fn duration_words(secs: u64) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

#[cfg(test)]
mod pressure_notice_tests {
    use super::*;
    use crate::gate::PressureStatus;

    fn status(active: bool, shedding: &[&str]) -> PressureStatus {
        PressureStatus { active, external_mb: Some(6144), budget_mb: Some(8000), loaded_mb: 9000, shedding: shedding.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn announces_each_shed_engine_once_and_the_end_of_the_pressure() {
        let (mut told, mut was_active) = (HashSet::new(), false);
        let (title, body) = pressure_notice(&status(true, &["gemma-4-12b"]), &mut told, &mut was_active).expect("a notice for the first shed engine");
        assert_eq!(title, "Cogitator is freeing video memory");
        assert!(body.contains("gemma-4-12b") && body.contains("6.0 GB"), "{body}");
        assert!(pressure_notice(&status(true, &["gemma-4-12b"]), &mut told, &mut was_active).is_none(), "the same engine is not announced twice");
        let (_, body) = pressure_notice(&status(true, &["gemma-4-12b", "humanizer"]), &mut told, &mut was_active).expect("a second engine is new");
        assert!(body.contains("humanizer") && !body.contains("gemma-4-12b"), "{body}");
        let (title, _) = pressure_notice(&status(false, &[]), &mut told, &mut was_active).expect("a notice when the pressure ends");
        assert_eq!(title, "Cogitator has its video memory back");
        assert!(pressure_notice(&status(false, &[]), &mut told, &mut was_active).is_none());
        assert!(told.is_empty());
    }

    #[test]
    fn configured_residents_and_warm_capacity_follow_registration() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg: Config = toml::from_str("data_dir = 'unused'\n[ledger]\ntotal_mb = 16384\nfloor_mb = 2900\n[[engines]]\nid = 'laya'\ncommand = 'unused'\nport = 8001\nmemory_mb = 7800\nresident = true\n[[engines]]\nid = 'guard'\ncommand = 'unused'\nport = 8002\nmemory_mb = 1300\nresident = true\n[[engines]]\nid = 'humanizer'\ncommand = 'unused'\nport = 8003\nmemory_mb = 3500\nwarm = true\n[[engines]]\nid = 'embeddings'\ncommand = 'unused'\nport = 8004\nmemory_mb = 1500\nwarm = true\n").unwrap();
        cfg.data_dir = dir.path().to_path_buf();
        let manager = Manager::new(&cfg);
        let view = manager.view();
        assert_eq!(view.residents_mb, 9100);
        assert_eq!(view.reserved_mb, 9100);
        assert_eq!(view.warm_unfit, ["humanizer"]);
        let mut resident = cfg.engines[0].clone();
        resident.id = "another-essential".into();
        resident.port = 8005;
        resident.memory_mb = 5000;
        assert!(manager.register(resident));
        let view = manager.view();
        assert_eq!(view.residents_mb, 14100);
        assert_eq!(view.reserved_mb, 14100);
        assert_eq!(view.warm_unfit, ["embeddings", "humanizer"]);
        assert_eq!(manager.ledger.lock().unwrap().plan("optional", 1, 0), Admission::NoCapacity);
    }

    #[test]
    fn job_log_open_failure_is_cached_until_the_retry_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs/events.jsonl");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"invalid checkpoint\n").unwrap();
        let cfg: Config = serde_json::from_value(serde_json::json!({ "data_dir": dir.path() })).unwrap();
        let manager = Manager::new(&cfg);

        let first_error = manager.jobs().err().unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(manager.jobs().err().unwrap().to_string(), first_error.to_string());
        if let JobLogState::Unavailable { retry_at, .. } = &mut *manager.jobs.lock().unwrap() {
            *retry_at = Instant::now();
        }
        let log = manager.jobs().unwrap();
        assert!(Arc::ptr_eq(&log, &manager.jobs().unwrap()));
    }

    #[test]
    fn warm_wait_reasons_explain_each_retryable_skip() {
        assert_eq!(warm_wait_reason(&LoadError::Deferred).as_deref(), Some("needs another engine evicted; the keeper never evicts"));
        assert_eq!(warm_wait_reason(&LoadError::NoCapacity).as_deref(), Some("not enough memory; the keeper never evicts"));
        assert_eq!(warm_wait_reason(&LoadError::GateClosed("game running".into())).as_deref(), Some("load gate is closed: game running"));
        assert_eq!(warm_wait_reason(&LoadError::Preempted(5)), warm_wait_reason(&LoadError::Preempted(10)));
        assert_ne!(warm_wait_reason(&LoadError::GateClosed("paused".into())), warm_wait_reason(&LoadError::GateClosed("game running".into())));
        assert!(warm_wait_reason(&LoadError::StartFailed("missing executable".into())).is_none());
    }

    #[test]
    fn stays_quiet_when_nothing_was_ever_shed() {
        let (mut told, mut was_active) = (HashSet::new(), false);
        assert!(pressure_notice(&status(false, &[]), &mut told, &mut was_active).is_none());
    }
}

#[cfg(test)]
mod resident_watchdog_tests {
    use super::*;

    #[test]
    fn resident_refusal_logs_changes_and_reminds_after_ten_minutes() {
        let mut refusals = HashMap::new();
        let start = Instant::now();
        let change = start + Duration::from_secs(599);
        assert!(resident_refusal_is_due(&mut refusals, "guest", "paused", start));
        assert!(!resident_refusal_is_due(&mut refusals, "guest", "paused", change));
        assert!(resident_refusal_is_due(&mut refusals, "guest", "game running", change));
        assert!(resident_refusal_is_due(&mut refusals, "spare", "paused", change));
        assert!(!resident_refusal_is_due(&mut refusals, "guest", "game running", change + Duration::from_secs(599)));
        let reminder = change + Duration::from_secs(600);
        assert!(resident_refusal_is_due(&mut refusals, "guest", "game running", reminder));
        assert!(!resident_refusal_is_due(&mut refusals, "guest", "game running", reminder));
        refusals.remove("guest");
        assert!(resident_refusal_is_due(&mut refusals, "guest", "game running", reminder));
    }
}
