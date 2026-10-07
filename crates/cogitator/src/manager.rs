//! Starts, watches and stops engine processes under the memory ledger.
//!
//! Loads are serialized by one admit lock, so the ledger plan and the eviction it implies
//! are never interleaved with another load. Ledger changes happen synchronously under a
//! std mutex and never across an await.

use cogitator_core::config::{Config, EngineConfig};
use cogitator_core::keys::Class;
use cogitator_core::ledger::{Admission, Entry, Ledger};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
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

struct Engine {
    cfg: EngineConfig,
    load_lock: tokio::sync::Mutex<()>,
    child: Mutex<Option<Child>>,
}

pub struct Manager {
    data_dir: PathBuf,
    started: Instant,
    ledger: Mutex<Ledger>,
    admit: tokio::sync::Mutex<()>,
    engines: HashMap<String, Engine>,
    roles: HashMap<String, Vec<String>>,
    http: reqwest::Client,
}

/// Holds a loaded model open: while a lease exists the model cannot be evicted or idled out.
pub struct Lease {
    manager: Arc<Manager>,
    id: String,
    pub port: u16,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let now = self.manager.now_ms();
        let mut ledger = self.manager.ledger.lock().unwrap();
        if let Some(e) = ledger.get_mut(&self.id) {
            e.in_flight = e.in_flight.saturating_sub(1);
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
}

#[derive(Debug, Serialize)]
pub struct LedgerView {
    pub budget_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub models: Vec<ModelState>,
}

impl Manager {
    pub fn new(cfg: &Config) -> Arc<Self> {
        let engines = cfg
            .engines
            .iter()
            .map(|e| {
                (
                    e.id.clone(),
                    Engine { cfg: e.clone(), load_lock: tokio::sync::Mutex::new(()), child: Mutex::new(None) },
                )
            })
            .collect();
        Arc::new(Self {
            data_dir: cfg.data_dir.clone(),
            started: Instant::now(),
            ledger: Mutex::new(Ledger::new(cfg.ledger.budget_mb())),
            admit: tokio::sync::Mutex::new(()),
            engines,
            roles: cfg.roles.iter().map(|r| (r.name.clone(), r.chain.clone())).collect(),
            http: reqwest::Client::builder().no_proxy().build().expect("http client"),
        })
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn has_model(&self, id: &str) -> bool {
        self.engines.contains_key(id) || self.roles.contains_key(id)
    }

    /// The models that may serve a name, in order: itself for a model, its chain for a role.
    pub fn candidates(&self, name: &str) -> Vec<String> {
        if self.engines.contains_key(name) {
            vec![name.to_string()]
        } else {
            self.roles.get(name).cloned().unwrap_or_default()
        }
    }

    pub fn role_names(&self) -> Vec<(String, Vec<String>)> {
        let mut roles: Vec<_> = self.roles.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        roles.sort();
        roles
    }

    pub fn model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.engines.keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn engine_config(&self, id: &str) -> Option<&EngineConfig> {
        self.engines.get(id).map(|e| &e.cfg)
    }

    /// Reports whether a request for `name` could be served right now, without loading or evicting anything.
    pub fn probe(&self, name: &str, class: Class) -> Probe {
        let ledger = self.ledger.lock().unwrap();
        for id in self.candidates(name) {
            let cfg = &self.engines[&id].cfg;
            match ledger.entries().iter().find(|e| e.id == id) {
                Some(e) if e.in_flight == 0 => return Probe::Idle(id),
                Some(_) => continue,
                None => {
                    let admit = ledger.plan(&id, cfg.memory_mb, cfg.priority);
                    let ok = match class {
                        Class::Low => admit == Admission::Fits,
                        Class::Normal => admit != Admission::NoCapacity,
                    };
                    if ok {
                        return Probe::Loadable(id);
                    }
                }
            }
        }
        Probe::Busy
    }

    pub fn view(&self) -> LedgerView {
        let ledger = self.ledger.lock().unwrap();
        let mut ids: Vec<&String> = self.engines.keys().collect();
        ids.sort();
        let models = ids
            .into_iter()
            .map(|id| {
                let cfg = &self.engines[id].cfg;
                match ledger.entries().iter().find(|e| &e.id == id) {
                    Some(e) => ModelState {
                        id: id.clone(),
                        state: if e.in_flight > 0 { "busy" } else { "ready" },
                        memory_mb: e.mb,
                        in_flight: e.in_flight,
                    },
                    None => ModelState { id: id.clone(), state: "installed", memory_mb: cfg.memory_mb, in_flight: 0 },
                }
            })
            .collect();
        LedgerView { budget_mb: ledger.budget_mb(), used_mb: ledger.used_mb(), free_mb: ledger.free_mb(), models }
    }

    pub fn is_busy(&self, id: &str) -> bool {
        let ledger = self.ledger.lock().unwrap();
        ledger.entries().iter().any(|e| e.id == id && e.in_flight > 0)
    }

    fn try_lease(self: &Arc<Self>, id: &str) -> Option<Lease> {
        let now = self.now_ms();
        let mut ledger = self.ledger.lock().unwrap();
        let e = ledger.get_mut(id)?;
        e.in_flight += 1;
        e.last_used = now;
        Some(Lease { manager: self.clone(), id: id.to_string(), port: self.engines[id].cfg.port })
    }

    /// Serves a name from the first candidate that can take the request, and says which one it was.
    pub async fn ensure_any(self: &Arc<Self>, name: &str, class: Class) -> Result<(Lease, String), LoadError> {
        self.ensure_any_except(name, class, &[]).await
    }

    /// Like `ensure_any`, but never tries the models in `skip` (ones that just failed this request).
    pub async fn ensure_any_except(self: &Arc<Self>, name: &str, class: Class, skip: &[String]) -> Result<(Lease, String), LoadError> {
        let candidates: Vec<String> = self.candidates(name).into_iter().filter(|c| !skip.contains(c)).collect();
        if candidates.is_empty() {
            return Err(LoadError::NotFound);
        }
        let mut worst: Option<LoadError> = None;
        for id in candidates {
            match self.ensure_loaded(&id, class).await {
                Ok(lease) => return Ok((lease, id)),
                Err(e) => {
                    tracing::warn!(model = %id, error = %e, "candidate could not serve, trying the next");
                    let rank = |e: &LoadError| match e {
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

    /// Returns a lease on a running engine, loading it (and evicting idle, less important models) if needed.
    /// A low-class caller may load only when nothing has to be evicted.
    pub async fn ensure_loaded(self: &Arc<Self>, id: &str, class: Class) -> Result<Lease, LoadError> {
        let engine = self.engines.get(id).ok_or(LoadError::NotFound)?;
        let _own = engine.load_lock.lock().await;
        if let Some(lease) = self.try_lease(id) {
            return Ok(lease);
        }
        let _admit = self.admit.lock().await;
        if let Some(lease) = self.try_lease(id) {
            return Ok(lease);
        }

        let victims = {
            let now = self.now_ms();
            let mut ledger = self.ledger.lock().unwrap();
            let victims = match ledger.plan(id, engine.cfg.memory_mb, engine.cfg.priority) {
                Admission::Fits => Vec::new(),
                Admission::Evict(_) if class == Class::Low => return Err(LoadError::Deferred),
                Admission::Evict(v) => v,
                Admission::NoCapacity => return Err(LoadError::NoCapacity),
            };
            for v in &victims {
                ledger.remove(v);
            }
            ledger.add(Entry {
                id: id.to_string(),
                mb: engine.cfg.memory_mb,
                priority: engine.cfg.priority,
                last_used: now,
                in_flight: 1,
            });
            victims
        };
        for v in &victims {
            self.kill(v).await;
        }

        match self.spawn_and_wait(engine).await {
            Ok(()) => Ok(Lease { manager: self.clone(), id: id.to_string(), port: engine.cfg.port }),
            Err(e) => {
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
        let log = std::fs::File::create(log_dir.join(format!("{}.log", cfg.id)))
            .map_err(|e| LoadError::StartFailed(e.to_string()))?;
        let log_err = log.try_clone().map_err(|e| LoadError::StartFailed(e.to_string()))?;

        let mut cmd = Command::new(&cfg.command);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err))
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let child = cmd.spawn().map_err(|e| LoadError::StartFailed(e.to_string()))?;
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
        let child = self.engines.get(id).and_then(|e| e.child.lock().unwrap().take());
        if let Some(mut c) = child {
            let _ = c.kill().await;
        }
    }

    /// Unloads models that have been idle longer than their time-to-live.
    pub async fn sweep_idle(self: &Arc<Self>) {
        let _admit = self.admit.lock().await;
        let now = self.now_ms();
        let expired: Vec<String> = {
            let mut ledger = self.ledger.lock().unwrap();
            let ids: Vec<String> = ledger
                .entries()
                .iter()
                .filter(|e| {
                    let ttl = self.engines[&e.id].cfg.idle_ttl_secs * 1000;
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

    /// Frees everything now, the manual yield. Models in flight are left alone.
    pub async fn yield_all(self: &Arc<Self>) -> Vec<String> {
        let _admit = self.admit.lock().await;
        let ids: Vec<String> = {
            let mut ledger = self.ledger.lock().unwrap();
            let ids: Vec<String> = ledger.entries().iter().filter(|e| e.in_flight == 0).map(|e| e.id.clone()).collect();
            for id in &ids {
                ledger.remove(id);
            }
            ids
        };
        for id in &ids {
            self.kill(id).await;
        }
        ids
    }

    pub async fn shutdown(self: &Arc<Self>) {
        let _admit = self.admit.lock().await;
        let ids: Vec<String> = self.engines.keys().cloned().collect();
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
        }
    });
}
