//! Memory leases. A program asks for video memory, Cogitator frees it, keeps its own engines out of it, and loads the
//! same engines again after the program releases the lease, exits, or runs out of time.
//!
//! The figure a lease asks for is memory the program needs on top of what it already holds. While a lease is held, the
//! ledger sets that much aside, so anything that still fits beside it loads as usual and anything that does not is
//! refused like any other full machine.

use super::{LoadError, Manager};
use crate::comfy::ComfyClient;
use crate::gate::Holder;
use cogitator_core::config::{EngineConfig, MEDIA_ENGINE_ID};
use cogitator_core::keys::Class;
use cogitator_core::ledger::Admission;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STATE_FILE: &str = "leases.json";
/// How long freed memory gets to show up in the sensors after the last engine has stopped.
const SETTLE: Duration = Duration::from_secs(10);
/// The pause between two restore attempts, so engines come back one at a time.
const RESTORE_SPACING: Duration = Duration::from_secs(5);
const HOLDER_MAX: usize = 80;
const REASON_MAX: usize = 200;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseRequest {
    /// Who is asking, as a person would recognize it.
    pub holder: String,
    #[serde(default)]
    pub vram_mb: u64,
    /// System memory that must be available when the lease is granted.
    #[serde(default)]
    pub ram_mb: u64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    /// How long to keep trying before answering that the memory is not there.
    #[serde(default)]
    pub wait_secs: u64,
    /// A process on this machine; the lease ends when it exits.
    #[serde(default)]
    pub pid: Option<u32>,
    /// Engines to leave loaded, such as a media engine the requester is about to use.
    #[serde(default)]
    pub keep: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Renewal {
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    /// A smaller figure than the lease holds now. A lease can shrink, not grow.
    #[serde(default)]
    pub vram_mb: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryLease {
    pub id: String,
    pub holder: String,
    #[serde(default)]
    pub reason: String,
    pub vram_mb: u64,
    #[serde(default)]
    pub ram_mb: u64,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub keep: Vec<String>,
    /// Unix seconds.
    pub created: u64,
    pub expires: u64,
    /// The engines unloaded for this lease.
    #[serde(default)]
    pub evicted: Vec<String>,
    /// False while the memory is still being freed.
    pub granted: bool,
    /// Why the machine's owner wants the memory back: a game or a pause started while the lease was held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanted_back: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaseView {
    #[serde(flatten)]
    pub lease: MemoryLease,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaseStatus {
    pub leases: Vec<LeaseView>,
    /// Engines that will be loaded again, in the order they are tried.
    pub restore: Vec<String>,
    /// Memory the ledger is holding back for the leases.
    pub set_aside_mb: u64,
}

#[derive(Debug, Clone)]
pub enum LeaseError {
    Invalid(String),
    Refused { reason: String, holders: Vec<Holder> },
    NotFound,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct LeaseState {
    #[serde(default)]
    leases: Vec<MemoryLease>,
    #[serde(default)]
    restore: Vec<String>,
    /// Video memory other programs held when the first of the current leases was asked for.
    #[serde(default)]
    baseline_mb: Option<u64>,
    /// Unix seconds at which the last lease ended; restoring waits a while after it.
    #[serde(default)]
    released_at: Option<u64>,
    #[serde(skip)]
    last_restore: Option<Instant>,
}

impl LeaseState {
    pub(super) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(STATE_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else { return Self::default() };
        match serde_json::from_str::<Self>(&text) {
            Ok(mut state) => {
                // A lease that was still being freed when the service stopped was never answered.
                let (granted, unanswered): (Vec<_>, Vec<_>) = std::mem::take(&mut state.leases).into_iter().partition(|l| l.granted);
                state.leases = granted;
                for lease in unanswered {
                    state.queue_restore(&lease.evicted);
                }
                state
            }
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "the saved leases cannot be read; starting with none");
                Self::default()
            }
        }
    }

    fn save(&self, data_dir: &Path) {
        let path = data_dir.join(STATE_FILE);
        let temp = data_dir.join(format!("{STATE_FILE}.tmp"));
        let written = serde_json::to_vec_pretty(self)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::create_dir_all(data_dir).and_then(|()| std::fs::write(&temp, bytes)))
            .and_then(|()| std::fs::rename(&temp, &path));
        if let Err(error) = written {
            tracing::warn!(%error, path = %path.display(), "could not save the leases");
        }
    }

    fn queue_restore(&mut self, ids: &[String]) {
        for id in ids {
            if !self.restore.contains(id) {
                self.restore.push(id.clone());
            }
        }
    }

    fn leased_mb(&self) -> u64 {
        self.leases.iter().map(|l| l.vram_mb).fold(0, u64::saturating_add)
    }

    fn end(&mut self, index: usize) -> MemoryLease {
        let lease = self.leases.remove(index);
        self.queue_restore(&lease.evicted);
        self.released_at = Some(unix_now());
        if self.leases.is_empty() {
            self.baseline_mb = None;
        }
        lease
    }
}

/// What the GPU sensors say, in MB.
#[derive(Debug, Clone, Copy)]
struct Measured {
    total: u64,
    free: u64,
    /// Video memory held by other programs: what is used and is not Cogitator's.
    external: u64,
    headroom: u64,
}

struct Victim {
    id: String,
    mb: u64,
    order: (bool, u8, std::cmp::Reverse<u8>, u64),
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("lease-{:x}-{:x}", nanos as u64, NEXT.fetch_add(1, Ordering::Relaxed))
}

fn process_alive(pid: u32) -> bool {
    let table = crate::gate::process_table();
    // A platform that cannot list processes leaves the time limit as the only end.
    table.is_empty() || table.iter().any(|(p, _, _)| *p == pid)
}

fn refused(reason: impl Into<String>) -> LeaseError {
    LeaseError::Refused { reason: reason.into(), holders: Vec::new() }
}

impl Manager {
    fn forget_sample(&self) {
        if let Some(gate) = &self.gate {
            gate.forget_sample();
        }
    }

    fn measured(&self) -> Option<Measured> {
        let gate = self.gate.as_ref()?;
        let s = gate.sample();
        let (total, free) = (s.vram_total_mb?, s.vram_free_mb?);
        let ours = s.vram_cogitator_mb.unwrap_or_else(|| self.ledger.lock().unwrap().used_mb());
        Some(Measured { total, free, external: total.saturating_sub(free).saturating_sub(ours), headroom: gate.config().headroom_mb(s.vram_total_mb) })
    }

    /// Recomputes what the ledger holds back for the leases. Call it before any admission decision, never while holding
    /// the ledger.
    pub(super) fn refresh_lease(&self) {
        let (leased, baseline) = {
            let state = self.leases.lock().unwrap();
            (state.leased_mb(), state.baseline_mb)
        };
        let measured = if leased == 0 { None } else { self.measured() };
        let exempt: Vec<String> = if leased == 0 {
            Vec::new()
        } else {
            self.engines.read().unwrap().values().filter(|e| e.cfg.cpu_only()).map(|e| e.cfg.id.clone()).collect()
        };
        let mut ledger = self.ledger.lock().unwrap();
        let budget = ledger.budget_mb();
        let set_aside = match measured {
            _ if leased == 0 => 0,
            None => leased.min(budget),
            Some(m) => {
                let taken = m.external.max(baseline.unwrap_or(m.external).saturating_add(leased));
                budget.saturating_sub(m.total.saturating_sub(taken).saturating_sub(m.headroom))
            }
        };
        ledger.set_leased(set_aside, exempt);
    }

    /// Why a load is refused because of the leases, for an engine that is not already running.
    pub(super) fn lease_refusal(&self, cfg: &EngineConfig, loaded: bool) -> Option<String> {
        if loaded || cfg.cpu_only() {
            return None;
        }
        let who = {
            let state = self.leases.lock().unwrap();
            let lease = state.leases.iter().max_by_key(|l| l.vram_mb).filter(|l| l.vram_mb > 0)?;
            format!("video memory is leased to {} ({} MB)", lease.holder, state.leased_mb())
        };
        let (cap, used) = {
            let ledger = self.ledger.lock().unwrap();
            (ledger.budget_mb().saturating_sub(ledger.leased_mb()), ledger.used_mb())
        };
        // An elastic engine weighs nothing on the ledger but uses real memory, so its own size is checked here.
        let fits = if cfg.elastic { cfg.memory_mb <= cap.saturating_sub(used) } else { cfg.ledger_mb() <= cap };
        (!fits).then_some(who)
    }

    /// Why a load is refused because the system is nearly out of memory to commit.
    pub(super) fn commit_refusal(&self) -> Option<String> {
        let gate = self.gate.as_ref()?;
        let floor = gate.config().commit_floor_mb;
        let free = gate.sample().commit_free_mb?;
        (floor > 0 && free < floor).then(|| format!("system memory is short: {free} MB is left to commit and {floor} MB must stay free"))
    }

    /// True while a restore is queued for this engine and the pause after the last lease has not passed.
    pub(super) fn lease_holds_back(&self, id: &str) -> bool {
        let state = self.leases.lock().unwrap();
        state.restore.iter().any(|r| r == id) && state.released_at.is_some_and(|at| unix_now() < at.saturating_add(self.lease_cfg.restore_delay_secs))
    }

    /// The owner unloaded this engine, or it is running again: it is no longer waiting to be restored.
    pub(super) fn lease_forget(&self, id: &str) {
        let mut state = self.leases.lock().unwrap();
        let before = state.restore.len();
        state.restore.retain(|r| r != id);
        let mut changed = before != state.restore.len();
        for lease in &mut state.leases {
            let before = lease.evicted.len();
            lease.evicted.retain(|r| r != id);
            changed |= before != lease.evicted.len();
        }
        if changed {
            state.save(&self.data_dir);
        }
    }

    /// The owner asked for all the memory: nothing waits to be restored.
    pub(super) fn lease_forget_all(&self) {
        let mut state = self.leases.lock().unwrap();
        if state.restore.is_empty() && state.leases.iter().all(|l| l.evicted.is_empty()) {
            return;
        }
        state.restore.clear();
        for lease in &mut state.leases {
            lease.evicted.clear();
        }
        state.save(&self.data_dir);
    }

    fn is_generation_engine(&self, id: &str) -> bool {
        id == MEDIA_ENGINE_ID || self.sd.as_ref().is_some_and(|sd| sd.engines().iter().any(|e| e.id == id))
    }

    /// True while the media engine has work that other programs sent it directly, which the ledger never sees.
    pub(crate) async fn has_outside_work(&self, id: &str) -> bool {
        if id != MEDIA_ENGINE_ID || !self.is_loaded(id) {
            return false;
        }
        let Some(engine) = self.engine(id) else { return false };
        // The engine's queue also holds the jobs Cogitator sent it, which the ledger already counts. Both sides of the
        // question are read, so a job of its own that ends meanwhile is not taken for someone else's.
        let ours = || self.ledger.lock().unwrap().entries().iter().find(|e| e.id == id).map_or(0, |e| e.in_flight as usize);
        let before = ours();
        let Some(queued) = ComfyClient::local(engine.cfg.port).queue_len().await else { return false };
        queued > before.max(ours())
    }

    pub fn lease_status(&self) -> LeaseStatus {
        self.refresh_lease();
        let now = unix_now();
        let set_aside_mb = self.ledger.lock().unwrap().leased_mb();
        let state = self.leases.lock().unwrap();
        LeaseStatus {
            leases: state.leases.iter().map(|l| LeaseView { lease: l.clone(), expires_in_secs: l.expires.saturating_sub(now) }).collect(),
            restore: state.restore.clone(),
            set_aside_mb,
        }
    }

    /// Grants a lease once the memory is free, or says why it cannot.
    pub async fn request_lease(self: &Arc<Self>, request: LeaseRequest) -> Result<MemoryLease, LeaseError> {
        let holder = request.holder.trim();
        if holder.is_empty() || holder.chars().count() > HOLDER_MAX || holder.chars().any(char::is_control) {
            return Err(LeaseError::Invalid(format!("holder must be 1 to {HOLDER_MAX} characters on one line")));
        }
        if request.reason.chars().count() > REASON_MAX || request.reason.chars().any(char::is_control) {
            return Err(LeaseError::Invalid(format!("reason must be at most {REASON_MAX} characters on one line")));
        }
        if request.vram_mb == 0 && request.ram_mb == 0 {
            return Err(LeaseError::Invalid("ask for vram_mb, ram_mb, or both".into()));
        }
        if request.ttl_secs == Some(0) {
            return Err(LeaseError::Invalid("ttl_secs must be above 0".into()));
        }
        let (manager, (answer, waiting)) = (self.clone(), tokio::sync::oneshot::channel());
        // The work runs on its own task: a requester that hangs up must not leave the memory half freed.
        tokio::spawn(async move {
            let deadline = Instant::now() + Duration::from_secs(request.wait_secs.min(manager.lease_cfg.max_wait_secs));
            manager.lease_waiting.fetch_add(1, Ordering::SeqCst);
            let result = loop {
                match manager.try_grant(&request).await {
                    Err(LeaseError::Refused { .. }) if Instant::now() < deadline && !answer.is_closed() => tokio::time::sleep(Duration::from_secs(1)).await,
                    result => break result,
                }
            };
            manager.lease_waiting.fetch_sub(1, Ordering::SeqCst);
            if let Err(Ok(lease)) = answer.send(result) {
                tracing::warn!(lease = %lease.id, holder = %lease.holder, "the requester hung up before the answer; releasing the lease");
                let _ = manager.release_lease(&lease.id);
            }
        });
        waiting.await.unwrap_or_else(|_| Err(refused("the lease request was interrupted")))
    }

    /// Video memory a new lease could have right now without unloading anything, leaving out the lease `own`.
    fn lease_room(&self, own: Option<&str>) -> (u64, Option<Measured>) {
        let (others, baseline) = {
            let state = self.leases.lock().unwrap();
            (state.leases.iter().filter(|l| Some(l.id.as_str()) != own).map(|l| l.vram_mb).sum::<u64>(), state.baseline_mb)
        };
        match self.measured() {
            Some(m) => {
                // What earlier holders have not taken yet is still theirs.
                let outstanding = baseline.map_or(others, |b| b.saturating_add(others).saturating_sub(m.external).min(others));
                (m.free.saturating_sub(m.headroom).saturating_sub(outstanding), Some(m))
            }
            None => {
                let ledger = self.ledger.lock().unwrap();
                (ledger.budget_mb().saturating_sub(ledger.used_mb()).saturating_sub(others), None)
            }
        }
    }

    /// Loaded engines a lease may unload, in the order it takes them: idle before busy, then ordinary, warm, always-on,
    /// and pinned engines, the least important and longest unused first.
    fn lease_victims(&self, keep: &[String]) -> Vec<Victim> {
        let entries = self.loaded_entries();
        let mut victims: Vec<Victim> = entries
            .into_iter()
            .filter(|e| !e.draining && e.interactive_in_flight == 0 && !keep.contains(&e.id))
            .filter(|e| !(e.in_flight > 0 && self.is_generation_engine(&e.id)))
            .filter_map(|e| {
                let engine = self.engine(&e.id)?;
                let cfg = &engine.cfg;
                if cfg.cpu_only() || (cfg.elastic && cfg.stays_up) {
                    return None;
                }
                let pid = engine.child.lock().unwrap().as_ref().and_then(|c| c.id());
                let measured = pid.and_then(|pid| self.gate.as_ref()?.process_vram_mb(pid));
                if measured == Some(0) {
                    return None;
                }
                let tier = if cfg.pinned { 3 } else if cfg.resident || cfg.elastic { 2 } else if cfg.warm { 1 } else { 0 };
                Some(Victim { mb: measured.unwrap_or(cfg.memory_mb), order: (e.in_flight > 0, tier, std::cmp::Reverse(e.priority), e.last_used), id: e.id })
            })
            .collect();
        victims.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        victims
    }

    /// Stops one engine for a lease. An automated request in flight gets the drain time first.
    async fn evict_for_lease(self: &Arc<Self>, id: &str) -> bool {
        let Some(engine) = self.engine(id) else { return false };
        if self.has_outside_work(id).await {
            return false;
        }
        {
            let mut ledger = self.ledger.lock().unwrap();
            let Some(entry) = ledger.get_mut(id) else { return false };
            if entry.draining || entry.interactive_in_flight > 0 {
                return false;
            }
            entry.draining = true;
        }
        let deadline = Instant::now() + Duration::from_secs(self.preempt_drain_secs);
        while self.is_busy(id) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _own = engine.load_lock.lock().await;
        let _admit = self.admit.lock().await;
        {
            let mut ledger = self.ledger.lock().unwrap();
            if !ledger.entries().iter().any(|e| e.id == id && e.draining) {
                return false;
            }
            if ledger.entries().iter().any(|e| e.id == id && e.in_flight > 0) {
                engine.run.lock().unwrap().send_replace(true);
            }
            ledger.remove(id);
        }
        tracing::info!(model = %id, "unloading for a memory lease");
        self.kill(id).await;
        true
    }

    /// True once the sensors (or, without them, the ledger) show the lease's memory as free.
    fn lease_met(&self, lease: &MemoryLease) -> bool {
        let video = lease.vram_mb == 0 || self.lease_room(Some(&lease.id)).0 >= lease.vram_mb;
        video && self.system_memory_shortfall(lease.ram_mb).is_none()
    }

    fn system_memory_shortfall(&self, ram_mb: u64) -> Option<String> {
        if ram_mb == 0 {
            return None;
        }
        let gate = self.gate.as_ref();
        let (ram, commit, floor) = match gate {
            Some(gate) => {
                let s = gate.sample();
                (s.ram_free_mb, s.commit_free_mb, gate.config().commit_floor_mb)
            }
            None => (crate::platform::available_ram_mb(), crate::platform::available_commit_mb(), 0),
        };
        if let Some(free) = ram.filter(|free| *free < ram_mb) {
            return Some(format!("{ram_mb} MB of system memory was asked for and {free} MB is available"));
        }
        commit
            .filter(|free| *free < ram_mb.saturating_add(floor))
            .map(|free| format!("{ram_mb} MB of system memory was asked for and {free} MB is left to commit, of which {floor} MB must stay free"))
    }

    fn memory_holders(&self) -> Vec<Holder> {
        self.gate.as_ref().map(|g| g.vram_holders().into_iter().take(8).collect()).unwrap_or_default()
    }

    async fn try_grant(self: &Arc<Self>, request: &LeaseRequest) -> Result<MemoryLease, LeaseError> {
        let _turn = self.lease_turn.lock().await;
        if let Some(why) = self.gate.as_ref().and_then(|g| g.media_hold()) {
            return Err(refused(why));
        }
        // Feasibility comes first, so a request that cannot be met unloads nothing.
        let (mut room, measured) = self.lease_room(None);
        if request.vram_mb > room {
            if self.ask_outsiders_to_yield().await {
                tokio::time::sleep(Duration::from_secs(1)).await;
                self.forget_sample();
                room = self.lease_room(None).0;
            }
            let mut reachable = room;
            for victim in self.lease_victims(&request.keep) {
                if !self.has_outside_work(&victim.id).await {
                    reachable = reachable.saturating_add(victim.mb);
                }
            }
            if request.vram_mb > reachable {
                return Err(LeaseError::Refused {
                    reason: format!("{} MB of video memory was asked for and at most {reachable} MB can be freed", request.vram_mb),
                    holders: self.memory_holders(),
                });
            }
        }
        if let Some(why) = self.system_memory_shortfall(request.ram_mb)
            && self.loaded_entries().is_empty()
        {
            return Err(refused(why));
        }

        let now = unix_now();
        let ttl = request.ttl_secs.unwrap_or(self.lease_cfg.default_ttl_secs).min(self.lease_cfg.max_hold_secs);
        let mut lease = MemoryLease {
            id: new_id(),
            holder: request.holder.trim().to_string(),
            reason: request.reason.clone(),
            vram_mb: request.vram_mb,
            ram_mb: request.ram_mb,
            pid: request.pid,
            keep: request.keep.clone(),
            created: now,
            expires: now.saturating_add(ttl),
            evicted: Vec::new(),
            granted: false,
            wanted_back: None,
        };
        {
            let mut state = self.leases.lock().unwrap();
            if state.leases.is_empty() {
                state.baseline_mb = measured.map(|m| m.external);
            }
            state.leases.push(lease.clone());
        }
        self.refresh_lease();

        // Engines already on the list to come back stay there; the ones taken now are added as they go.
        let mut victims = self.lease_victims(&request.keep).into_iter();
        while !self.lease_met(&lease) {
            let Some(victim) = victims.next() else { break };
            // With the video memory already met, only system memory is short, and any engine gives some back.
            if self.evict_for_lease(&victim.id).await {
                lease.evicted.push(victim.id);
                self.record_evicted(&lease);
                self.forget_sample();
            }
        }
        let settle = Instant::now() + SETTLE;
        while !self.lease_met(&lease) && !lease.evicted.is_empty() && Instant::now() < settle {
            tokio::time::sleep(Duration::from_millis(250)).await;
            self.forget_sample();
        }

        if !self.lease_met(&lease) {
            let reason = self.system_memory_shortfall(lease.ram_mb).unwrap_or_else(|| {
                format!("{} MB of video memory was asked for and only {} MB came free", lease.vram_mb, self.lease_room(Some(&lease.id)).0)
            });
            {
                let mut state = self.leases.lock().unwrap();
                if let Some(index) = state.leases.iter().position(|l| l.id == lease.id) {
                    state.end(index);
                    state.save(&self.data_dir);
                }
            }
            self.refresh_lease();
            return Err(LeaseError::Refused { reason, holders: self.memory_holders() });
        }

        lease.granted = true;
        // Waiting for the memory must not come out of the holder's time.
        lease.expires = unix_now().saturating_add(ttl);
        {
            let mut state = self.leases.lock().unwrap();
            if let Some(held) = state.leases.iter_mut().find(|l| l.id == lease.id) {
                *held = lease.clone();
            }
            state.save(&self.data_dir);
        }
        self.refresh_lease();
        tracing::info!(lease = %lease.id, holder = %lease.holder, vram_mb = lease.vram_mb, ttl_secs = ttl, evicted = %lease.evicted.join(", "), "memory lease granted");
        Ok(lease)
    }

    /// Saved as each engine goes, so a restart in the middle still knows what to bring back.
    fn record_evicted(&self, lease: &MemoryLease) {
        let mut state = self.leases.lock().unwrap();
        if let Some(held) = state.leases.iter_mut().find(|l| l.id == lease.id) {
            held.evicted = lease.evicted.clone();
            state.save(&self.data_dir);
        }
    }

    /// Extends a lease, shrinks it, or both.
    pub fn renew_lease(&self, id: &str, renewal: &Renewal) -> Result<MemoryLease, LeaseError> {
        if renewal.ttl_secs == Some(0) {
            return Err(LeaseError::Invalid("ttl_secs must be above 0".into()));
        }
        if let Some(why) = self.gate.as_ref().and_then(|g| g.media_hold()) {
            return Err(refused(format!("{why}; release the lease when the current step ends")));
        }
        let lease = {
            let mut state = self.leases.lock().unwrap();
            let max_hold = self.lease_cfg.max_hold_secs;
            let ttl = renewal.ttl_secs.unwrap_or(self.lease_cfg.default_ttl_secs);
            let Some(held) = state.leases.iter_mut().find(|l| l.id == id && l.granted) else { return Err(LeaseError::NotFound) };
            if renewal.vram_mb.is_some_and(|mb| mb > held.vram_mb) {
                return Err(LeaseError::Invalid("a lease can shrink, not grow; ask for another lease".into()));
            }
            let limit = held.created.saturating_add(max_hold);
            if unix_now() >= limit {
                return Err(refused(format!("the lease has been held for the {max_hold} s limit")));
            }
            held.expires = unix_now().saturating_add(ttl).min(limit);
            held.vram_mb = renewal.vram_mb.unwrap_or(held.vram_mb);
            let lease = held.clone();
            state.save(&self.data_dir);
            lease
        };
        self.refresh_lease();
        Ok(lease)
    }

    /// Ends a lease. This is the signal that the memory may be used again.
    pub fn release_lease(&self, id: &str) -> Result<MemoryLease, LeaseError> {
        let lease = {
            let mut state = self.leases.lock().unwrap();
            let Some(index) = state.leases.iter().position(|l| l.id == id && l.granted) else { return Err(LeaseError::NotFound) };
            let lease = state.end(index);
            state.save(&self.data_dir);
            lease
        };
        self.refresh_lease();
        tracing::info!(lease = %lease.id, holder = %lease.holder, "memory lease released");
        Ok(lease)
    }

    /// Ends leases whose time is up or whose process has gone, and marks the ones the owner wants back.
    fn tend_leases(&self) {
        let now = unix_now();
        let ended: Vec<(String, &str)> = {
            let state = self.leases.lock().unwrap();
            if state.leases.is_empty() {
                Vec::new()
            } else {
                state
                    .leases
                    .iter()
                    .filter(|l| l.granted)
                    .filter_map(|l| {
                        if now >= l.expires {
                            Some((l.id.clone(), "its time ran out"))
                        } else {
                            l.pid.filter(|pid| !process_alive(*pid)).map(|_| (l.id.clone(), "its process exited"))
                        }
                    })
                    .collect()
            }
        };
        for (id, why) in ended {
            if let Ok(lease) = self.release_lease(&id) {
                tracing::info!(lease = %id, holder = %lease.holder, why, "memory lease ended");
            }
        }
        let wanted = self.gate.as_ref().and_then(|g| g.media_hold());
        let mut state = self.leases.lock().unwrap();
        let mut changed = false;
        for lease in &mut state.leases {
            if lease.wanted_back != wanted {
                lease.wanted_back = wanted.clone();
                changed = true;
            }
        }
        if changed {
            state.save(&self.data_dir);
        }
        drop(state);
        self.refresh_lease();
    }

    /// Loads the next engine a lease unloaded, if the memory allows. One per call, and it never evicts anything.
    async fn restore_one(self: &Arc<Self>) {
        if self.lease_waiting.load(Ordering::SeqCst) > 0 || self.gate.as_ref().is_some_and(|g| g.media_hold().is_some()) {
            return;
        }
        let queued = {
            let state = self.leases.lock().unwrap();
            let settling = state.released_at.is_some_and(|at| unix_now() < at.saturating_add(self.lease_cfg.restore_delay_secs));
            if settling || state.last_restore.is_some_and(|at| at.elapsed() < RESTORE_SPACING) {
                return;
            }
            state.restore.clone()
        };
        if queued.is_empty() {
            return;
        }
        let mut order: Vec<(u8, bool, bool, usize, String)> = Vec::new();
        for (position, id) in queued.into_iter().enumerate() {
            match self.engine(&id) {
                Some(e) if !self.is_loaded(&id) => order.push((e.cfg.priority, !e.cfg.resident, !e.cfg.warm, position, id)),
                _ => self.lease_forget(&id),
            }
        }
        order.sort();
        for (_, _, _, _, id) in order {
            let Some(engine) = self.engine(&id) else { continue };
            let cfg = &engine.cfg;
            let planned = self.ledger.lock().unwrap().plan_for(&id, cfg.ledger_mb(), cfg.priority, Class::Low);
            if planned != Admission::Fits || (!cfg.cpu_only() && self.measured().is_some() && self.lease_room(None).0 < cfg.memory_mb) {
                continue;
            }
            self.leases.lock().unwrap().last_restore = Some(Instant::now());
            match self.ensure_loaded(&id, Class::Normal).await {
                Ok(lease) => {
                    drop(lease);
                    tracing::info!(model = %id, "restored after a memory lease");
                }
                Err(LoadError::StartFailed(error)) => {
                    tracing::warn!(model = %id, %error, "could not restore an engine after a memory lease; it loads again on demand");
                    self.lease_forget(&id);
                }
                Err(error) => tracing::debug!(model = %id, %error, "restore waits"),
            }
            return;
        }
    }
}

/// Ends leases on time and brings back what they unloaded.
pub fn spawn_lease_keeper(manager: Arc<Manager>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            manager.tend_leases();
            manager.restore_one().await;
        }
    });
}
