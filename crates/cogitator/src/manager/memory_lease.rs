//! Memory leases let another program borrow video memory from Cogitator. Engines are unloaded to free it, and those
//! same engines load again when the program releases the lease, exits, or reaches the time limit.
//!
//! A program asks only for what it needs beyond the memory it already holds. The ledger sets that amount aside for the
//! length of the lease, so an engine can load if it fits in the remainder and otherwise gets the usual refusal for a
//! full machine.

use super::{LoadError, Manager};
use crate::comfy::ComfyClient;
use crate::gate::Holder;
use cogitator_core::config::{EngineConfig, MEDIA_ENGINE_ID};
use cogitator_core::keys::Class;
use cogitator_core::ledger::Admission;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STATE_FILE: &str = "leases.json";
/// How long to wait for freed memory to show in the sensors after the last engine has stopped.
const SETTLE: Duration = Duration::from_secs(10);
/// The pause between two restore attempts, so engines come back one at a time.
const RESTORE_SPACING: Duration = Duration::from_secs(5);
/// How long to wait for one engine's memory to show in the sensors before choosing the next engine.
const EVICT_SETTLE: Duration = Duration::from_secs(3);
/// Failed starts allowed before a restore is given up and the engine is left to load on demand.
const RESTORE_TRIES: u32 = 3;
const RESTORE_RETRY: Duration = Duration::from_secs(30);
const HOLDER_MAX: usize = 80;
const REASON_MAX: usize = 200;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseRequest {
    /// Who is asking, in words a person would recognize.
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
    /// Seconds Cogitator keeps trying to free memory for the lease before it answers that the memory is not there.
    #[serde(default)]
    pub wait_secs: u64,
    /// Process id, on this machine, that the lease is tied to. The lease ends when that process exits.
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
    /// A smaller figure than the lease holds now. A lease can shrink but cannot grow.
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

/// The memory lease section of the ledger view.
pub(super) struct Lending {
    pub leases: Vec<LeaseView>,
    pub restoring: Vec<String>,
    pub lendable_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaseStatus {
    pub leases: Vec<LeaseView>,
    /// Engines unloaded for leases that Cogitator will load again, in the order it tries them.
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
    /// Video memory other programs held when the first of the current leases was requested.
    #[serde(default)]
    baseline_mb: Option<u64>,
    /// When the last lease ended, in Unix seconds. Restoring waits a while after it.
    #[serde(default)]
    released_at: Option<u64>,
    #[serde(skip)]
    last_restore: Option<Instant>,
    /// Engines that failed to load again after a lease, keyed by engine id, with the failure count and the time of the
    /// next attempt.
    #[serde(skip)]
    failed: HashMap<String, (u32, Instant)>,
}

impl LeaseState {
    pub(super) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(STATE_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else { return Self::default() };
        match serde_json::from_str::<Self>(&text) {
            Ok(mut state) => {
                // The service can stop while it is still unloading engines for a lease. The requesting program never
                // got an answer, so that lease is dropped here and its `evicted` engines are queued to load again.
                let (granted, unanswered): (Vec<_>, Vec<_>) = std::mem::take(&mut state.leases).into_iter().partition(|l| l.granted);
                state.leases = granted;
                for lease in unanswered {
                    state.queue_restore(&lease.evicted);
                }
                state
            }
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not read the saved leases; starting with none");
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

    fn leased_mb(&self, unified: bool) -> u64 {
        self.leases.iter().map(|l| draw_mb(l.vram_mb, l.ram_mb, unified)).fold(0, u64::saturating_add)
    }

    /// The holder process and figure of each lease, except the lease `own`.
    fn claims(&self, own: Option<&str>, unified: bool) -> Vec<(Option<u32>, u64)> {
        self.leases.iter().filter(|l| Some(l.id.as_str()) != own).map(|l| (l.pid, draw_mb(l.vram_mb, l.ram_mb, unified))).collect()
    }

    fn end(&mut self, index: usize) -> MemoryLease {
        let lease = self.leases.remove(index);
        self.queue_restore(&lease.evicted);
        // A request refused without unloading anything must not delay restores.
        if lease.granted || !lease.evicted.is_empty() {
            self.released_at = Some(unix_now());
        }
        if self.leases.is_empty() {
            self.baseline_mb = None;
        }
        lease
    }
}

/// GPU sensor readings, in MB.
#[derive(Debug, Clone, Copy)]
struct Measured {
    total: u64,
    free: u64,
    /// Video memory in use by programs other than Cogitator and its engines.
    external: u64,
    headroom: u64,
    /// What Cogitator's engines use beyond the figure the ledger holds for them, such as an elastic guest's memory.
    unledgered: u64,
}

struct Victim {
    id: String,
    /// Video memory that unloading the engine gives back. 0 for an engine that holds only system memory.
    vram: u64,
    order: (bool, bool, u8, std::cmp::Reverse<u8>, u64),
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("lease-{:x}-{:x}", nanos as u64, NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Memory in MB that a lease takes from the pool the engines load into: `vram_mb` plus `ram_mb` when memory is
/// unified, `vram_mb` alone otherwise.
fn draw_mb(vram_mb: u64, ram_mb: u64, unified: bool) -> u64 {
    if unified { vram_mb.saturating_add(ram_mb) } else { vram_mb }
}

fn memory_kind(unified: bool) -> &'static str {
    if unified { "unified" } else { "video" }
}

fn process_alive(pid: u32) -> bool {
    let table = crate::gate::process_table();
    // On a platform that cannot list processes, only the time limit ends a lease unless it is released.
    table.is_empty() || table.iter().any(|(p, _, _)| *p == pid)
}

/// True when `pid` is this process or one of its ancestors, whose memory includes Cogitator's own engines.
fn holds_cogitator(pid: u32) -> bool {
    let table = crate::gate::process_table();
    let mut at = std::process::id();
    for _ in 0..=table.len() {
        if at == pid {
            return true;
        }
        let Some(parent) = table.iter().find(|(p, _, _)| *p == at).map(|(_, parent, _)| *parent) else { return false };
        if parent == at {
            return false;
        }
        at = parent;
    }
    false
}

/// Orders the engines that may be unloaded so that the ones needed to free the missing video memory come first.
/// `sizes` lists them in the order they would be taken, and an engine whose turn comes early is moved behind the
/// needed ones when the others free enough without it. The engines the request never reached follow last. The caller
/// takes anything after the needed ones only if the measured free memory still falls short.
fn needed_first(sizes: &[u64], shortfall: u64) -> Vec<usize> {
    let mut total = 0u64;
    let mut picked = 0;
    while picked < sizes.len() && total < shortfall {
        total = total.saturating_add(sizes[picked]);
        picked += 1;
    }
    let mut spared = vec![false; picked];
    for i in (0..picked).rev() {
        if total.saturating_sub(sizes[i]) >= shortfall {
            total -= sizes[i];
            spared[i] = true;
        }
    }
    let (later, mut order): (Vec<usize>, Vec<usize>) = (0..picked).partition(|i| spared[*i]);
    order.extend(later);
    order.extend(picked..sizes.len());
    order
}

#[cfg(test)]
mod order_tests {
    use super::needed_first;

    #[test]
    fn an_engine_the_request_does_not_need_goes_to_the_back() {
        assert_eq!(needed_first(&[2000, 4000], 3000), [1, 0]);
        assert_eq!(needed_first(&[2000, 4000], 5000), [0, 1]);
        assert_eq!(needed_first(&[3000, 1000, 4000, 500], 6000), [0, 2, 1, 3]);
        assert_eq!(needed_first(&[2000, 4000], 0), [0, 1]);
        assert_eq!(needed_first(&[2000], 9000), [0]);
    }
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

    fn unified(&self) -> bool {
        self.gate.as_ref().map_or_else(|| crate::platform::detect().unified, |g| g.unified_memory())
    }

    fn measured(&self) -> Option<Measured> {
        let gate = self.gate.as_ref()?;
        let s = gate.sample();
        let (total, free) = (s.vram_total_mb?, s.vram_free_mb?);
        let running: Vec<(String, u32)> =
            self.engines.read().unwrap().values().filter_map(|e| Some((e.cfg.id.clone(), e.child.lock().unwrap().as_ref()?.id()?))).collect();
        let entries = self.loaded_entries();
        // Without a measured figure for Cogitator's own memory, anything beyond the ledger is already in `external`.
        let unledgered = match s.vram_cogitator_mb {
            Some(_) => running
                .iter()
                .map(|(id, pid)| gate.process_vram_mb(*pid).unwrap_or(0).saturating_sub(entries.iter().find(|e| &e.id == id).map_or(0, |e| e.mb)))
                .sum(),
            None => 0,
        };
        let ours = s.vram_cogitator_mb.unwrap_or_else(|| self.ledger.lock().unwrap().used_mb());
        Some(Measured { total, free, external: total.saturating_sub(free).saturating_sub(ours), headroom: gate.config().headroom_mb(s.vram_total_mb), unledgered })
    }

    /// How much of the leased memory the holders have not taken yet, and how much the holders that name a process were
    /// measured to hold. A lease with no readable process is assumed to have taken whatever other programs' memory grew
    /// by since the first lease.
    fn outstanding(&self, claims: &[(Option<u32>, u64)], baseline: Option<u64>, external: u64) -> (u64, u64) {
        let (mut exact, mut used, mut pooled) = (0u64, 0u64, 0u64);
        for (pid, asked) in claims {
            match pid.filter(|pid| !holds_cogitator(*pid)).and_then(|pid| self.gate.as_ref()?.process_vram_mb(pid)) {
                Some(taken) => {
                    exact = exact.saturating_add(asked.saturating_sub(taken));
                    used = used.saturating_add(taken.min(*asked));
                }
                None => pooled = pooled.saturating_add(*asked),
            }
        }
        let growth = baseline.map_or(0, |b| external.saturating_sub(b.saturating_add(used)));
        (exact.saturating_add(pooled.saturating_sub(growth)), used)
    }

    /// Recomputes what the ledger holds back for the leases. Call it before any admission decision, and never while
    /// holding the ledger.
    pub(super) fn refresh_lease(&self) {
        let _one = self.lease_refresh.lock().unwrap();
        let unified = self.unified();
        let (claims, leased, baseline) = {
            let state = self.leases.lock().unwrap();
            (state.claims(None, unified), state.leased_mb(unified), state.baseline_mb)
        };
        let measured = if leased == 0 { None } else { self.measured() };
        let exempt: Vec<String> = if leased == 0 || unified {
            Vec::new()
        } else {
            self.engines.read().unwrap().values().filter(|e| e.cfg.cpu_only()).map(|e| e.cfg.id.clone()).collect()
        };
        let held = measured.map(|m| {
            let (outstanding, used) = self.outstanding(&claims, baseline, m.external);
            let taken = m.external.max(baseline.unwrap_or(m.external).saturating_add(used)).saturating_add(outstanding).saturating_add(m.unledgered);
            m.total.saturating_sub(taken).saturating_sub(m.headroom)
        });
        let mut ledger = self.ledger.lock().unwrap();
        let budget = ledger.budget_mb();
        let set_aside = match held {
            _ if leased == 0 => 0,
            None => leased.min(budget),
            Some(left) => budget.saturating_sub(left),
        };
        ledger.set_leased(set_aside, exempt);
    }

    /// Why the leases cause a load to be refused, for an engine that is not already running.
    pub(super) fn lease_refusal(&self, cfg: &EngineConfig, loaded: bool) -> Option<String> {
        let unified = self.unified();
        if loaded || (cfg.cpu_only() && !unified) {
            return None;
        }
        let who = {
            let state = self.leases.lock().unwrap();
            let draw = |l: &&MemoryLease| draw_mb(l.vram_mb, l.ram_mb, unified);
            let lease = state.leases.iter().max_by_key(draw).filter(|l| draw(l) > 0)?;
            format!("{} memory is leased to {} ({} MB)", memory_kind(unified), lease.holder, state.leased_mb(unified))
        };
        let (cap, used) = {
            let ledger = self.ledger.lock().unwrap();
            (ledger.budget_mb().saturating_sub(ledger.leased_mb()), ledger.used_mb())
        };
        // An elastic engine weighs nothing on the ledger but uses real memory, so its own size is checked here.
        let fits = if cfg.elastic { cfg.memory_mb <= cap.saturating_sub(used) } else { cfg.ledger_mb() <= cap };
        (!fits).then_some(who)
    }

    /// Returns the reason to refuse an engine load when the system's free commit memory is under `commit_floor_mb`.
    pub(super) fn commit_refusal(&self) -> Option<String> {
        let gate = self.gate.as_ref()?;
        let floor = gate.config().commit_floor_mb;
        let free = gate.sample().commit_free_mb?;
        (floor > 0 && free < floor).then(|| format!("system memory is short: {free} MB is left to commit and {floor} MB must stay free"))
    }

    /// Tells the keepers not to load engine `id`. This is true while a held lease has it in `evicted`, and also while
    /// it is queued for restore and a lease request is pending or the last lease has just ended. A chat or other
    /// request for the engine still loads it if it fits.
    pub(super) fn lease_holds_back(&self, id: &str) -> bool {
        let waiting = self.lease_waiting.load(Ordering::SeqCst) > 0;
        let state = self.leases.lock().unwrap();
        state.leases.iter().any(|l| l.evicted.iter().any(|e| e == id))
            || (state.restore.iter().any(|r| r == id) && (waiting || state.released_at.is_some_and(|at| unix_now() < at.saturating_add(self.lease_cfg.restore_delay_secs))))
    }

    /// True while the engine is still waiting to be loaded again after a lease.
    pub(super) fn lease_queued(&self, id: &str) -> bool {
        self.leases.lock().unwrap().restore.iter().any(|r| r == id)
    }

    /// Takes an engine off the restore list because the owner unloaded it or it is running again. Returns whether it
    /// was waiting.
    pub(super) fn lease_forget(&self, id: &str) -> bool {
        let mut state = self.leases.lock().unwrap();
        let before = state.restore.len();
        state.restore.retain(|r| r != id);
        state.failed.remove(id);
        let mut changed = before != state.restore.len();
        for lease in &mut state.leases {
            let before = lease.evicted.len();
            lease.evicted.retain(|r| r != id);
            changed |= before != lease.evicted.len();
        }
        if changed {
            state.save(&self.data_dir);
        }
        changed
    }

    /// Empties the restore queue when all memory is being freed, so no engine unloaded for a lease loads again by
    /// itself. Returns the engines that were in the queue.
    pub(super) fn lease_forget_all(&self) -> Vec<String> {
        let mut state = self.leases.lock().unwrap();
        let mut forgotten = std::mem::take(&mut state.restore);
        for lease in &mut state.leases {
            forgotten.append(&mut lease.evicted);
        }
        state.failed.clear();
        if !forgotten.is_empty() {
            state.save(&self.data_dir);
        }
        forgotten
    }

    fn is_generation_engine(&self, id: &str) -> bool {
        id == MEDIA_ENGINE_ID || self.sd.as_ref().is_some_and(|sd| sd.engines().iter().any(|e| e.id == id))
    }

    /// True while the media engine has work that other programs sent it directly, which the ledger never sees. An
    /// engine that does not give its queue is assumed to have such work, since unloading it could cut a job short.
    pub(crate) async fn has_outside_work(&self, id: &str) -> bool {
        if id != MEDIA_ENGINE_ID || !self.is_loaded(id) {
            return false;
        }
        let Some(engine) = self.engine(id) else { return false };
        ComfyClient::local(engine.cfg.port).outside_jobs().await.is_none_or(|jobs| jobs > 0)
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

    /// Collects the leases, the engines waiting to load again, and how much could be lent now. It locks the lease
    /// list and the ledger, so the caller must hold neither.
    pub(super) fn lending(&self) -> Lending {
        let now = unix_now();
        let (leases, restoring) = {
            let state = self.leases.lock().unwrap();
            let leases = state.leases.iter().filter(|l| l.granted).map(|l| LeaseView { lease: l.clone(), expires_in_secs: l.expires.saturating_sub(now) }).collect();
            (leases, state.restore.clone())
        };
        let lendable_mb = if self.media_hold().is_some() {
            0
        } else {
            let reclaim = self.lease_victims(&[]).iter().map(|v| v.vram).fold(0, u64::saturating_add);
            self.lease_room(None).0.saturating_add(reclaim).min(self.lease_ceiling())
        };
        Lending { leases, restoring, lendable_mb }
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
        if let Some(pid) = request.pid.filter(|pid| !process_alive(*pid)) {
            return Err(LeaseError::Invalid(format!("No process with id {pid} is running on the gateway's machine. Use the id of a process running there, or leave pid out.")));
        }
        let (manager, (answer, waiting)) = (self.clone(), tokio::sync::oneshot::channel());
        // The work runs on its own task so that a requester hanging up does not leave the memory half freed.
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
        let unified = self.unified();
        let (claims, others, baseline) = {
            let state = self.leases.lock().unwrap();
            let claims = state.claims(own, unified);
            let others = claims.iter().map(|(_, mb)| *mb).fold(0, u64::saturating_add);
            (claims, others, state.baseline_mb)
        };
        match self.measured() {
            Some(m) => {
                // `m.free` still includes video memory that was granted to earlier leases but not yet allocated by
                // their holders, so `outstanding` is subtracted.
                let (outstanding, _) = self.outstanding(&claims, baseline, m.external);
                (m.free.saturating_sub(m.headroom).saturating_sub(outstanding), Some(m))
            }
            None => {
                let ledger = self.ledger.lock().unwrap();
                (ledger.budget_mb().saturating_sub(ledger.used_mb()).saturating_sub(others), None)
            }
        }
    }

    /// The most video memory any lease could be granted on this machine.
    fn lease_ceiling(&self) -> u64 {
        match self.measured() {
            Some(m) => m.total.saturating_sub(m.headroom),
            None => self.ledger.lock().unwrap().budget_mb(),
        }
    }

    /// Loaded engines a lease may unload, in the order it takes them: idle before busy, then ordinary, warm, always-on,
    /// and pinned engines, with the least important and longest unused first. Engines holding no video memory come
    /// after those that do, and are taken only for system memory.
    fn lease_victims(&self, keep: &[String]) -> Vec<Victim> {
        let measuring = self.measured().is_some();
        let mut victims: Vec<Victim> = self
            .loaded_entries()
            .into_iter()
            .filter(|e| !e.draining && e.interactive_in_flight == 0 && !keep.contains(&e.id))
            .filter(|e| !(e.in_flight > 0 && self.is_generation_engine(&e.id)))
            .filter_map(|e| {
                let engine = self.engine(&e.id)?;
                let cfg = &engine.cfg;
                if cfg.elastic && cfg.stays_up {
                    return None;
                }
                let pid = engine.child.lock().unwrap().as_ref().and_then(|c| c.id());
                let vram = if cfg.cpu_only() && !self.unified() {
                    0
                } else if measuring {
                    pid.and_then(|pid| self.gate.as_ref()?.process_vram_mb(pid)).unwrap_or(cfg.memory_mb)
                } else {
                    cfg.ledger_mb()
                };
                let tier = if cfg.pinned { 3 } else if cfg.resident || cfg.elastic { 2 } else if cfg.warm { 1 } else { 0 };
                Some(Victim { vram, order: (e.in_flight > 0, vram == 0, tier, std::cmp::Reverse(e.priority), e.last_used), id: e.id })
            })
            .collect();
        victims.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        victims
    }

    /// System memory that unloading the engine gives back, measured from its processes or, failing that, taken from its
    /// size.
    fn engine_system_mb(&self, id: &str) -> u64 {
        let Some(engine) = self.engine(id) else { return 0 };
        let pid = engine.child.lock().unwrap().as_ref().and_then(|c| c.id());
        let measured: Vec<u64> = pid
            .map(|pid| crate::vram::tree(&[pid], &crate::gate::process_table()).into_iter().filter_map(crate::platform::process_private_mb).collect())
            .unwrap_or_default();
        if measured.is_empty() { engine.cfg.memory_mb } else { measured.into_iter().sum() }
    }

    /// Stops one engine for a lease. An automated request in flight gets the drain time first. The caller holds the
    /// admission lock, so nothing loads in the meantime.
    async fn evict_for_lease(self: &Arc<Self>, id: &str) -> bool {
        let Some(engine) = self.engine(id) else { return false };
        let generation = self.is_generation_engine(id);
        {
            let mut ledger = self.ledger.lock().unwrap();
            let Some(entry) = ledger.get_mut(id) else { return false };
            // Skip the unload if a generation job has started on this engine since it was picked for eviction. The job
            // runs to its end.
            if entry.draining || entry.interactive_in_flight > 0 || (generation && entry.in_flight > 0) {
                return false;
            }
            entry.draining = true;
        }
        let deadline = Instant::now() + Duration::from_secs(self.preempt_drain_secs);
        while self.is_busy(id) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Read last, right before the unload, because draining does not stop a job sent straight to the engine.
        if self.has_outside_work(id).await {
            if let Some(entry) = self.ledger.lock().unwrap().get_mut(id) {
                entry.draining = false;
            }
            return false;
        }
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

    /// True once the sensors (or the ledger, without sensors) show the lease's memory as free.
    fn lease_met(&self, lease: &MemoryLease) -> bool {
        let need = draw_mb(lease.vram_mb, lease.ram_mb, self.unified());
        let video = need == 0 || self.lease_room(Some(&lease.id)).0 >= need;
        video && self.system_memory_shortfall(lease.ram_mb, 0).is_none()
    }

    /// Why `ram_mb` of system memory is not available, counting `reclaim` MB that unloading engines would give back.
    fn system_memory_shortfall(&self, ram_mb: u64, reclaim: u64) -> Option<String> {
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
        if let Some(free) = ram.map(|free| free.saturating_add(reclaim)).filter(|free| *free < ram_mb) {
            return Some(format!("cannot lease {ram_mb} MB of system memory: only {free} MB can be made available"));
        }
        commit
            .map(|free| free.saturating_add(reclaim))
            .filter(|free| *free < ram_mb.saturating_add(floor))
            .map(|free| format!("the request needs {ram_mb} MB of system memory, but only {free} MB can be left to commit and {floor} MB of that must stay free"))
    }

    fn memory_holders(&self) -> Vec<Holder> {
        self.gate.as_ref().map(|g| g.vram_holders().into_iter().take(8).collect()).unwrap_or_default()
    }

    fn lease_refused(&self, reason: String) -> LeaseError {
        LeaseError::Refused { reason, holders: self.memory_holders() }
    }

    fn media_hold(&self) -> Option<String> {
        self.gate.as_ref().and_then(|g| g.media_hold())
    }

    async fn try_grant(self: &Arc<Self>, request: &LeaseRequest) -> Result<MemoryLease, LeaseError> {
        let _turn = self.lease_turn.lock().await;
        // A load in progress has not taken its memory yet, so nothing is read until it has finished.
        let _admit = self.admit.lock().await;
        if let Some(why) = self.media_hold() {
            return Err(refused(why));
        }
        self.forget_sample();

        // Check the request against `lease_ceiling` before evicting, so a lease that is too large to grant unloads no
        // engines.
        let ceiling = self.lease_ceiling();
        let unified = self.unified();
        let (need, kind) = (draw_mb(request.vram_mb, request.ram_mb, unified), memory_kind(unified));
        if need > ceiling {
            return Err(self.lease_refused(format!("the request needs {need} MB of {kind} memory, but at most {ceiling} MB can be freed")));
        }
        let mut victims = Vec::new();
        for victim in self.lease_victims(&request.keep) {
            if !self.has_outside_work(&victim.id).await {
                victims.push(victim);
            }
        }
        let reclaim: u64 = victims.iter().map(|v| v.vram).fold(0, u64::saturating_add);
        let mut room = self.lease_room(None).0;
        if need > room.saturating_add(reclaim) {
            if self.ask_outsiders_to_yield().await {
                tokio::time::sleep(Duration::from_secs(1)).await;
                self.forget_sample();
                room = self.lease_room(None).0;
            }
            let reachable = room.saturating_add(reclaim);
            if need > reachable {
                return Err(self.lease_refused(format!("{need} MB of {kind} memory was asked for and at most {reachable} MB can be freed")));
            }
        }
        if self.system_memory_shortfall(request.ram_mb, 0).is_some() {
            let reclaim = victims.iter().map(|v| self.engine_system_mb(&v.id)).fold(0, u64::saturating_add);
            if let Some(why) = self.system_memory_shortfall(request.ram_mb, reclaim) {
                return Err(refused(why));
            }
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
        // Read again here so that memory an outside server has just given up is not counted against the lease.
        let external = self.measured().map(|m| m.external);
        {
            let mut state = self.leases.lock().unwrap();
            if state.leases.is_empty() {
                state.baseline_mb = external;
            }
            state.leases.push(lease.clone());
        }
        self.refresh_lease();

        // Engines already waiting to be restored stay on the list, and the ones taken now are added as they are
        // unloaded.
        if request.ram_mb == 0 || unified {
            let held: Vec<u64> = victims.iter().map(|v| v.vram).collect();
            let order = needed_first(&held, need.saturating_sub(room));
            let mut taken: Vec<Option<Victim>> = victims.into_iter().map(Some).collect();
            victims = order.into_iter().filter_map(|i| taken[i].take()).collect();
        }
        let mut victims = victims.into_iter();
        while !self.lease_met(&lease) && self.media_hold().is_none() {
            let Some(victim) = victims.next() else { break };
            if victim.vram == 0 && self.system_memory_shortfall(lease.ram_mb, 0).is_none() {
                continue;
            }
            let target = self.lease_room(Some(&lease.id)).0.saturating_add(victim.vram / 2);
            if self.evict_for_lease(&victim.id).await {
                lease.evicted.push(victim.id);
                self.record_evicted(&lease);
                // The sensors take a moment to show memory freed by an unloaded engine. Poll until the lease has its
                // room or `EVICT_SETTLE` runs out, because a stale reading would cause another engine to be unloaded
                // for nothing.
                let until = Instant::now() + EVICT_SETTLE;
                loop {
                    self.forget_sample();
                    if self.lease_met(&lease) || self.lease_room(Some(&lease.id)).0 >= target || Instant::now() >= until {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
        let settle = Instant::now() + SETTLE;
        while !self.lease_met(&lease) && !lease.evicted.is_empty() && self.media_hold().is_none() && Instant::now() < settle {
            tokio::time::sleep(Duration::from_millis(250)).await;
            self.forget_sample();
        }

        let held = self.media_hold();
        if held.is_some() || !self.lease_met(&lease) {
            let reason = held.or_else(|| self.system_memory_shortfall(lease.ram_mb, 0)).unwrap_or_else(|| {
                format!("the request needs {need} MB of {kind} memory, but only {} MB came free", self.lease_room(Some(&lease.id)).0)
            });
            {
                let mut state = self.leases.lock().unwrap();
                if let Some(index) = state.leases.iter().position(|l| l.id == lease.id) {
                    state.end(index);
                    state.save(&self.data_dir);
                }
            }
            self.refresh_lease();
            return Err(self.lease_refused(reason));
        }

        lease.granted = true;
        // Start the lease's `ttl` now that the memory is free, so the time spent unloading engines is not charged to
        // the holder.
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

    /// Saved as each engine is unloaded, so a restart partway through still knows what to bring back.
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
                return Err(LeaseError::Invalid("a memory lease can only be made smaller; request another lease for the extra memory".into()));
            }
            let limit = held.created.saturating_add(max_hold);
            if unix_now() >= limit {
                return Err(refused(format!("the lease has reached the {max_hold} s limit")));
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

    /// Ends a granted lease and lets engines load into its memory again.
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

    /// Loads the next engine a lease unloaded, if the memory allows. Each call loads at most one and never evicts
    /// anything.
    async fn restore_one(self: &Arc<Self>) {
        if self.lease_waiting.load(Ordering::SeqCst) > 0 || self.media_hold().is_some() {
            return;
        }
        let (queued, resting) = {
            let state = self.leases.lock().unwrap();
            let settling = state.released_at.is_some_and(|at| unix_now() < at.saturating_add(self.lease_cfg.restore_delay_secs));
            if settling || state.last_restore.is_some_and(|at| at.elapsed() < RESTORE_SPACING) {
                return;
            }
            let resting: Vec<String> = state.failed.iter().filter(|(_, (_, again))| Instant::now() < *again).map(|(id, _)| id.clone()).collect();
            (state.restore.clone(), resting)
        };
        if queued.is_empty() {
            return;
        }
        let mut order: Vec<(u8, bool, bool, usize, String)> = Vec::new();
        for (position, id) in queued.into_iter().enumerate() {
            match self.engine(&id) {
                // An engine that is loading now leaves the list once it has started.
                Some(e) if !self.is_loaded(&id) && !resting.contains(&id) && !self.lease_holds_back(&id) => {
                    order.push((e.cfg.priority, !e.cfg.resident, !e.cfg.warm, position, id));
                }
                Some(_) => {}
                None => {
                    self.lease_forget(&id);
                }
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
            match self.load(&id, Class::Normal, false).await {
                Ok(lease) => {
                    drop(lease);
                    tracing::info!(model = %id, "restored after a memory lease");
                }
                Err(LoadError::StartFailed(error)) => {
                    let tries = {
                        let mut state = self.leases.lock().unwrap();
                        let entry = state.failed.entry(id.clone()).or_insert((0, Instant::now()));
                        entry.0 += 1;
                        entry.1 = Instant::now() + RESTORE_RETRY * entry.0;
                        entry.0
                    };
                    if tries >= RESTORE_TRIES {
                        tracing::warn!(model = %id, %error, "could not restore an engine after a memory lease; it will load on demand");
                        self.lease_forget(&id);
                    } else {
                        tracing::info!(model = %id, %error, "an engine did not start after a memory lease; it will be tried again");
                    }
                }
                Err(error) => tracing::debug!(model = %id, %error, "restore is waiting"),
            }
            return;
        }
    }
}

/// Starts two independent tasks: one ends leases on time, and the other reloads the engines those leases unloaded. An
/// engine that is slow to start therefore cannot hold up a lease expiry or the notice that the owner wants the memory
/// back.
pub fn spawn_lease_keeper(manager: Arc<Manager>) {
    let restorer = manager.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            manager.tend_leases();
        }
    });
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            restorer.restore_one().await;
        }
    });
}
