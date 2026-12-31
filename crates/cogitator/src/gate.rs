//! The load gate: keeps a desktop GPU for the person at it.
//!
//! An engine marked `gated` loads only while the machine is quiet. Background (low-class) callers wait until
//! the person has been away for `idle_secs`; everyone waits while a game runs and while loading would leave less
//! than `vram_headroom_mb` of video memory free. A request the gate refuses falls to the next member of its
//! role chain, so work moves to another machine instead of queueing here.
//!
//! On a Linux node a Steam launch counts as a game, and the gateway answers a peer's roster poll with a refusal while the gate
//! holds, so the machine drops out of the fleet until the game exits.
//!
//! The owner can also pause the gate by hand (from the tray or the API): until the pause ends it behaves as if a game were
//! running, so nothing gated loads and idle gated engines unload, with no game to name.

use cogitator_core::config::GateConfig;
use cogitator_core::keys::Class;
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the sensors are read at most; a burst of requests shares one reading.
const SAMPLE_TTL: Duration = Duration::from_millis(1000);

/// What the sensors saw at one moment.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    /// Seconds since the last keyboard or mouse input.
    pub idle_secs: u64,
    /// The configured game executables that are running now.
    pub games: Vec<String>,
    /// Free and total video memory in MB; absent when the machine has no readable GPU.
    pub vram_free_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    /// Measured memory of this process and its children, including elastic engines; absent without process counters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_cogitator_mb: Option<u64>,
    /// RAM available to a new program in MB; absent where it cannot be read.
    pub ram_free_mb: Option<u64>,
    /// Commit memory the system has left, in MB. The field is omitted from the JSON on platforms that do not report it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_free_mb: Option<u64>,
}

/// How a media job may use the machine right now. The gate decides; the queue acts on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaPlan {
    /// Nothing starts and loaded media models are released: a game is running, the owner paused, or the machine has too
    /// little free memory to start the engine cold.
    Held(String),
    /// A person is at the machine and the job is background work: run with a reserve and a RAM cap.
    Gentle,
    /// The machine is quiet, or a person started the job and is waiting for it.
    Full,
}

/// Where the readings come from. The real one asks the operating system; a test supplies its own.
pub trait Sensors: Send + Sync {
    fn sample(&self, games: &[String]) -> Sample;

    /// Video memory each process holds, as (pid, MB). Empty where the system does not report it.
    fn vram_holders(&self) -> Vec<(u32, u64)> {
        Vec::new()
    }

    fn process_vram_mb(&self, _pid: u32) -> Option<u64> {
        None
    }

    /// Whether the GPU and the processor share one memory, as they do on macOS, where the sensors return true; the
    /// default is false. When this is true, a memory lease adds its video memory and system memory figures together
    /// and sets the sum aside from the pool that engines load into.
    fn unified_memory(&self) -> bool {
        false
    }
}

/// One program's share of the video memory, for a refusal message and the status page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Holder {
    pub name: String,
    pub mb: u64,
}

/// A holder smaller than this is noise in a message about why a model does not fit.
const HOLDER_FLOOR_MB: u64 = 100;

/// How long a reading of who holds video memory is reused; it is read only when a refusal or the status page asks.
const HOLDERS_TTL: Duration = Duration::from_secs(5);

/// The pid in a GPU Process Memory instance name such as `pid_1234_luid_0x00000000_0x0000F2B1_phys_0`.
#[cfg(any(windows, test))]
fn pid_of_instance(name: &str) -> Option<u32> {
    name.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// Folds per-process readings into per-program totals, largest first: names come from the process table, a program with
/// several processes (a browser) adds up, and Cogitator itself and everything it started are left out, since those engines
/// are the ones the ledger can unload and the gate is asking about everything else.
fn rank_holders(rows: &[(u32, u64)], table: &[(u32, u32, String)], own_pid: u32) -> Vec<Holder> {
    let parent_of: std::collections::HashMap<u32, u32> = table.iter().map(|(pid, parent, _)| (*pid, *parent)).collect();
    let ours = |mut pid: u32| {
        for _ in 0..16 {
            if pid == own_pid {
                return true;
            }
            match parent_of.get(&pid) {
                Some(p) if *p != pid && *p != 0 => pid = *p,
                _ => return false,
            }
        }
        false
    };
    let name_of: std::collections::HashMap<u32, &str> = table.iter().map(|(pid, _, name)| (*pid, name.as_str())).collect();
    let mut totals: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for (pid, mb) in rows {
        if ours(*pid) {
            continue;
        }
        let name = name_of.get(pid).map_or_else(|| format!("process {pid}"), |n| (*n).to_string());
        *totals.entry(name).or_default() += mb;
    }
    let mut ranked: Vec<Holder> = totals.into_iter().filter(|(_, mb)| *mb >= HOLDER_FLOOR_MB).map(|(name, mb)| Holder { name, mb }).collect();
    ranked.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(&b.name)));
    ranked
}

/// The refusal message's clause naming the biggest holders, or nothing when none is known.
fn holders_clause(holders: &[Holder]) -> String {
    if holders.is_empty() {
        return String::new();
    }
    let list: Vec<String> = holders.iter().take(4).map(|h| format!("{} {} MB", h.name, h.mb)).collect();
    format!(" (held by other programs: {})", list.join(", "))
}

#[derive(Debug, Clone, Copy)]
pub struct PressureMemory {
    pub free_mb: Option<u64>,
    pub total_mb: Option<u64>,
    pub measured_cogitator_mb: Option<u64>,
    pub loaded_mb: u64,
    pub headroom_mb: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressureBudget {
    pub external_mb: u64,
    pub budget_mb: u64,
    pub over_budget: bool,
}

pub fn pressure_budget(memory: PressureMemory) -> Option<PressureBudget> {
    let total = memory.total_mb?;
    let free = memory.free_mb?;
    let external_mb = total.saturating_sub(free).saturating_sub(memory.measured_cogitator_mb.unwrap_or(memory.loaded_mb));
    let budget_mb = total.saturating_sub(external_mb).saturating_sub(memory.headroom_mb);
    Some(PressureBudget { external_mb, budget_mb, over_budget: memory.loaded_mb > budget_mb })
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PressureStatus {
    pub active: bool,
    pub over_budget: bool,
    pub shedding_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_mb: Option<u64>,
    pub loaded_mb: u64,
    pub shedding: Vec<String>,
    pub draining: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_secs: Option<u64>,
}

#[derive(Default)]
struct PressureState {
    since: Option<Instant>,
    clear_since: Option<Instant>,
    active: bool,
}

impl PressureState {
    fn update(&mut self, now: Instant, pressure: bool, hold: Duration, clear: Duration) {
        if pressure {
            self.clear_since = None;
            let since = *self.since.get_or_insert(now);
            if now.duration_since(since) >= hold {
                self.active = true;
            }
        } else if self.since.is_some() && (!self.active || now.duration_since(*self.clear_since.get_or_insert(now)) >= clear) {
            if self.active {
                tracing::info!("video memory pressure cleared");
            }
            *self = Self::default();
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GateStatus {
    /// Whether a gated engine may load for a background caller right now, and for an interactive one.
    pub open_for_background: bool,
    pub open_for_interactive: bool,
    /// Why the gate is closed to a caller, in plain words.
    pub reasons: Vec<String>,
    /// Seconds until the gate opens for background work if only the person's presence is holding it shut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opens_in_secs: Option<u64>,
    /// Seconds left on a pause the owner set by hand; absent when the gate is not paused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_secs: Option<u64>,
    /// Programs other than Cogitator holding the most video memory, largest first, when the system can say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vram_holders: Vec<Holder>,
    pub sample: Sample,
}

pub struct Gate {
    cfg: GateConfig,
    sensors: Box<dyn Sensors>,
    last: Mutex<Option<(Instant, Sample)>>,
    /// The games seen at the latest reading that saw any, and when.
    last_games: Mutex<Option<(Instant, Vec<String>)>>,
    paused_until: Mutex<Option<Instant>>,
    holders: Mutex<Option<(Instant, Vec<Holder>)>>,
    pressure: Mutex<PressureState>,
}

impl Gate {
    pub fn new(cfg: GateConfig) -> Self {
        Self::with_sensors(cfg, Box::new(system::Sensors))
    }

    pub fn with_sensors(cfg: GateConfig, sensors: Box<dyn Sensors>) -> Self {
        Self { cfg, sensors, last: Mutex::new(None), last_games: Mutex::new(None), paused_until: Mutex::new(None), holders: Mutex::new(None), pressure: Mutex::new(PressureState::default()) }
    }

    /// The programs other than Cogitator that hold the most video memory, largest first; empty when the system does not
    /// say. Read on demand and reused for a few seconds, because it is only wanted to explain a refusal.
    pub fn vram_holders(&self) -> Vec<Holder> {
        let mut cache = self.holders.lock().unwrap();
        if let Some((at, h)) = cache.as_ref()
            && at.elapsed() < HOLDERS_TTL
        {
            return h.clone();
        }
        let rows = self.sensors.vram_holders();
        let ranked = if rows.is_empty() { Vec::new() } else { rank_holders(&rows, &process_table(), std::process::id()) };
        *cache = Some((Instant::now(), ranked.clone()));
        ranked
    }

    pub fn process_vram_mb(&self, pid: u32) -> Option<u64> {
        self.sensors.process_vram_mb(pid)
    }

    pub fn unified_memory(&self) -> bool {
        self.sensors.unified_memory()
    }

    pub fn pressure_status(&self, loaded_mb: u64) -> PressureStatus {
        let sample = self.sample();
        let memory = pressure_budget(PressureMemory {
            free_mb: sample.vram_free_mb,
            total_mb: sample.vram_total_mb,
            measured_cogitator_mb: sample.vram_cogitator_mb,
            loaded_mb,
            headroom_mb: self.cfg.headroom_mb(sample.vram_total_mb),
        });
        let mut pressure = self.pressure.lock().unwrap();
        if self.cfg.pressure_shed {
            let holds = memory.is_some_and(|m| m.over_budget) || self.forces_unload().is_some();
            pressure.update(Instant::now(), holds, Duration::from_secs(self.cfg.pressure_hold_secs), Duration::from_secs(self.cfg.pressure_clear_secs));
        }
        PressureStatus {
            active: pressure.active,
            over_budget: memory.is_some_and(|m| m.over_budget),
            shedding_enabled: self.cfg.pressure_shed,
            external_mb: memory.map(|m| m.external_mb),
            budget_mb: memory.map(|m| m.budget_mb),
            loaded_mb,
            since_secs: pressure.since.map(|at| at.elapsed().as_secs()),
            ..Default::default()
        }
    }

    pub fn pressure_refusal(&self, loaded_mb: u64, need_mb: u64, reclaimable_mb: u64, wait_for_clear: bool) -> Option<String> {
        if !self.cfg.pressure_shed || need_mb == 0 {
            return None;
        }
        let status = self.pressure_status(loaded_mb);
        if let Some(why) = self.media_hold() {
            return Some(why);
        }
        // A normal swap can release idle models; pressure must move work away while those models drain.
        let reclaimable = if status.since_secs.is_some() { 0 } else { reclaimable_mb };
        if let Some(budget) = status.budget_mb
            && loaded_mb.saturating_sub(reclaimable).saturating_add(need_mb) > budget
        {
            return Some(format!("video memory pressure: {loaded_mb} MB loaded plus {need_mb} MB exceeds the {budget} MB budget{}", holders_clause(&self.vram_holders())));
        }
        (status.active && wait_for_clear).then(|| format!("video memory pressure is waiting for {} s of clear readings{}", self.cfg.pressure_clear_secs, holders_clause(&self.vram_holders())))
    }

    pub fn config(&self) -> &GateConfig {
        &self.cfg
    }

    /// Keeps every gated engine out for `span`, replacing any pause already running.
    pub fn pause(&self, span: Duration) {
        *self.paused_until.lock().unwrap() = Some(Instant::now() + span);
    }

    pub fn resume(&self) {
        *self.paused_until.lock().unwrap() = None;
    }

    /// How long the owner's pause has left, if one is running.
    pub fn paused_for(&self) -> Option<Duration> {
        let mut until = self.paused_until.lock().unwrap();
        let left = until.map(|t| t.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero());
        if left.is_none() {
            *until = None;
        }
        left
    }

    /// Drops the cached reading so the next `sample` reads the sensors again.
    pub fn forget_sample(&self) {
        crate::vram::forget();
        *self.last.lock().unwrap() = None;
    }

    pub fn sample(&self) -> Sample {
        let mut last = self.last.lock().unwrap();
        if let Some((at, s)) = last.as_ref()
            && at.elapsed() < SAMPLE_TTL
        {
            return s.clone();
        }
        let mut s = self.sensors.sample(&self.cfg.games);
        self.hold_games(&mut s);
        *last = Some((Instant::now(), s.clone()));
        s
    }

    /// Keeps a game on the sample for `game_holdoff_secs` after the sensors last saw it. A launcher's game processes come
    /// and go while it starts, and a gap in them must not read as the game having exited: the warm engine would load
    /// into the video memory the game is allocating, then be evicted again when the game reappears.
    fn hold_games(&self, s: &mut Sample) {
        let mut seen = self.last_games.lock().unwrap();
        if !s.games.is_empty() {
            *seen = Some((Instant::now(), s.games.clone()));
        } else if let Some((at, games)) = seen.as_ref() {
            if at.elapsed() < Duration::from_secs(self.cfg.game_holdoff_secs) {
                s.games = games.clone();
            } else {
                *seen = None;
            }
        }
    }

    /// Whether a gated engine needing `need_mb` of video memory may serve a request of this class. `loaded` says the
    /// engine is already running, which never needs memory but is still refused to a background caller while the
    /// person is present, so a steady trickle of background work cannot keep it loaded.
    pub fn check(&self, class: Class, need_mb: u64, loaded: bool) -> Result<(), String> {
        self.check_reclaiming(class, need_mb, loaded, 0)
    }

    /// As `check`, counting `reclaimable_mb` of video memory that Cogitator's own idle engines hold and the ledger would
    /// free for this load, so swapping one model for another on a card they cannot share is not mistaken for a desktop
    /// that needs the memory.
    pub fn check_reclaiming(&self, class: Class, need_mb: u64, loaded: bool, reclaimable_mb: u64) -> Result<(), String> {
        let s = self.sample();
        if let Some(left) = self.paused_for() {
            return Err(format!("paused by the owner for {} more min", left.as_secs().div_ceil(60)));
        }
        if let Some(game) = s.games.first() {
            return Err(format!("{game} is running"));
        }
        if class == Class::Low && s.idle_secs < self.cfg.idle_secs {
            return Err(format!("the keyboard or mouse was used {} s ago; background work waits for {} s of quiet", s.idle_secs, self.cfg.idle_secs));
        }
        if !loaded
            && let Some(free) = s.vram_free_mb
            && free + reclaimable_mb < need_mb + self.cfg.headroom_mb(s.vram_total_mb)
        {
            return Err(format!(
                "only {free} MB of video memory is free and loading needs {need_mb} MB plus {} MB for the desktop{}",
                self.cfg.headroom_mb(s.vram_total_mb),
                holders_clause(&self.vram_holders())
            ));
        }
        Ok(())
    }

    /// True while something other than the person's presence keeps every caller out: a game, or too little free video
    /// memory to hold even the smallest load. The watcher unloads idle gated engines while this holds.
    pub fn forces_unload(&self) -> Option<String> {
        if let Some(left) = self.paused_for() {
            return Some(format!("paused by the owner for {} more min", left.as_secs().div_ceil(60)));
        }
        let s = self.sample();
        if let Some(game) = s.games.first() {
            return Some(format!("{game} is running"));
        }
        let free = s.vram_free_mb?;
        (free < self.cfg.headroom_mb(s.vram_total_mb)).then(|| format!("only {free} MB of video memory is free"))
    }

    /// What keeps media work off the machine whatever its class: the owner's pause or a running game. A job that is already
    /// running is interrupted for this and for nothing else; the person merely being present only makes it gentle.
    pub fn media_hold(&self) -> Option<String> {
        if let Some(left) = self.paused_for() {
            return Some(format!("paused by the owner for {} more min", left.as_secs().div_ceil(60)));
        }
        self.sample().games.first().map(|game| format!("{game} is running"))
    }

    /// The state a media job of `class` runs in. `need_mb` is the engine's own memory and `ram_floor_mb` what must stay
    /// available beyond it; both count only for a cold start (`loaded` false), since a loaded engine already holds its share.
    pub fn media_plan(&self, class: Class, loaded: bool, need_mb: u64, ram_floor_mb: u64) -> MediaPlan {
        if let Some(why) = self.media_hold() {
            return MediaPlan::Held(why);
        }
        let s = self.sample();
        if !loaded {
            if let Some(free) = s.vram_free_mb
                && free < self.cfg.headroom_mb(s.vram_total_mb)
            {
                return MediaPlan::Held(format!("only {free} MB of video memory is free and the desktop keeps {} MB", self.cfg.headroom_mb(s.vram_total_mb)));
            }
            if let Some(free) = s.ram_free_mb
                && free < need_mb + ram_floor_mb
            {
                return MediaPlan::Held(format!("only {free} MB of memory is available and starting the engine needs {need_mb} MB plus {ram_floor_mb} MB for the desktop"));
            }
        }
        if class != Class::Low || s.idle_secs >= self.cfg.idle_secs { MediaPlan::Full } else { MediaPlan::Gentle }
    }

    pub fn status(&self) -> GateStatus {
        let s = self.sample();
        let background = self.check(Class::Low, 0, true);
        let interactive = self.check(Class::Normal, 0, true);
        let mut reasons: Vec<String> = Vec::new();
        for r in [&background, &interactive] {
            if let Err(why) = r
                && !reasons.contains(why)
            {
                reasons.push(why.clone());
            }
        }
        let presence_only = background.is_err() && interactive.is_ok();
        GateStatus {
            open_for_background: background.is_ok(),
            open_for_interactive: interactive.is_ok(),
            reasons,
            opens_in_secs: presence_only.then(|| self.cfg.idle_secs.saturating_sub(s.idle_secs)),
            paused_secs: self.paused_for().map(|d| d.as_secs()),
            vram_holders: self.vram_holders(),
            sample: s,
        }
    }
}

/// Free and total video memory of the first GPU in MB, whether or not a gate is configured.
pub fn device_memory_mb() -> Option<(u64, u64)> {
    system::vram()
}

/// The first GPU's marketing name (for example "NVIDIA GeForce RTX 5080"), when NVML can read it.
pub fn device_name() -> Option<String> {
    system::gpu_name()
}

/// Every running process as (pid, parent pid, executable name); empty where it cannot be read.
pub fn process_table() -> Vec<(u32, u32, String)> {
    system::process_table()
}

#[cfg(target_os = "linux")]
pub(crate) use system::gpu_process_memory;

/// NVIDIA's management library, loaded at run time so a machine without the driver simply reads no GPU.
#[cfg(any(windows, target_os = "linux"))]
mod nvml {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    #[cfg(windows)]
    const LIBRARY: &str = "nvml.dll";
    #[cfg(target_os = "linux")]
    const LIBRARY: &str = "libnvidia-ml.so.1";

    #[repr(C)]
    #[derive(Default)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
    }

    struct Nvml {
        // Kept so the library stays loaded while the device handle is in use.
        _lib: libloading::Library,
        memory: unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32,
        name: Option<unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> i32>,
        device: usize,
    }

    fn nvml() -> Option<&'static Nvml> {
        static NVML: OnceLock<Option<Nvml>> = OnceLock::new();
        NVML.get_or_init(|| {
            // SAFETY: NVML's exported C functions have these signatures; the library stays loaded for the life of the process.
            unsafe {
                let lib = libloading::Library::new(LIBRARY).ok()?;
                let init: libloading::Symbol<unsafe extern "C" fn() -> i32> = lib.get(b"nvmlInit_v2\0").ok()?;
                let by_index: libloading::Symbol<unsafe extern "C" fn(u32, *mut *mut c_void) -> i32> = lib.get(b"nvmlDeviceGetHandleByIndex_v2\0").ok()?;
                let memory: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32> = lib.get(b"nvmlDeviceGetMemoryInfo\0").ok()?;
                if init() != 0 {
                    return None;
                }
                let mut device: *mut c_void = std::ptr::null_mut();
                if by_index(0, &mut device) != 0 {
                    return None;
                }
                let memory = *memory;
                let name = lib.get::<unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> i32>(b"nvmlDeviceGetName\0").ok().map(|f| *f);
                Some(Nvml { _lib: lib, memory, name, device: device as usize })
            }
        })
        .as_ref()
    }

    pub fn gpu_name() -> Option<String> {
        let n = nvml()?;
        let get = n.name?;
        let mut buf = [0u8; 96];
        // SAFETY: `device` came from NVML and the length passed is the buffer's real length.
        let rc = unsafe { get(n.device as *mut c_void, buf.as_mut_ptr(), buf.len() as u32) };
        if rc != 0 {
            return None;
        }
        let len = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..len]).trim().to_string();
        (!name.is_empty()).then_some(name)
    }

    #[cfg(target_os = "linux")]
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct NvmlProcess {
        pid: u32,
        used: u64,
        gpu_instance: u32,
        compute_instance: u32,
    }

    /// Video memory in MB by pid, from NVML's compute and graphics process lists. Linux only. None when neither list
    /// can be read.
    #[cfg(target_os = "linux")]
    pub fn processes() -> Option<std::collections::HashMap<u32, u64>> {
        type List = unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcess) -> i32;
        const NEEDS_ROOM: i32 = 7;
        const NOT_AVAILABLE: u64 = u64::MAX;
        let n = nvml()?;
        let mut used = std::collections::HashMap::new();
        let mut answered = false;
        for name in [&b"nvmlDeviceGetComputeRunningProcesses_v3\0"[..], &b"nvmlDeviceGetGraphicsRunningProcesses_v3\0"[..]] {
            // SAFETY: the export has the signature of `List`, and the library stays loaded with `n`.
            let Ok(list) = (unsafe { n._lib.get::<List>(name) }) else { continue };
            let mut room = 128u32;
            for _ in 0..3 {
                let mut rows = vec![NvmlProcess::default(); room as usize];
                let mut count = room;
                // SAFETY: `device` came from NVML and `rows` holds `count` entries.
                let rc = unsafe { list(n.device as *mut c_void, &mut count, rows.as_mut_ptr()) };
                if rc == NEEDS_ROOM {
                    room = count.saturating_add(32);
                    continue;
                }
                if rc == 0 {
                    answered = true;
                    for row in rows.iter().take(count as usize).filter(|r| r.used != NOT_AVAILABLE) {
                        // A process that does both compute and graphics work is in both lists with the same total, so
                        // keep the larger figure. Adding them would count its memory twice.
                        let mb = used.entry(row.pid).or_insert(0);
                        *mb = (row.used >> 20).max(*mb);
                    }
                }
                break;
            }
        }
        answered.then_some(used)
    }

    pub fn vram() -> Option<(u64, u64)> {
        let n = nvml()?;
        let mut m = NvmlMemory::default();
        // SAFETY: `device` came from NVML and `m` is a valid NVML memory struct.
        let rc = unsafe { (n.memory)(n.device as *mut c_void, &mut m) };
        (rc == 0).then_some((m.free / (1 << 20), m.total / (1 << 20)))
    }
}

#[cfg(windows)]
mod system {
    use super::Sample;
    use std::ffi::c_void;

    pub use super::nvml::{gpu_name, vram};

    #[repr(C)]
    struct LastInputInfo {
        size: u32,
        time: u32,
    }

    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }

    unsafe extern "system" {
        fn GetTickCount() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const SNAPSHOT_PROCESSES: u32 = 0x2;
    const INVALID_HANDLE: usize = usize::MAX;

    fn idle_secs() -> u64 {
        let mut info = LastInputInfo { size: std::mem::size_of::<LastInputInfo>() as u32, time: 0 };
        // SAFETY: `info` is a valid, correctly sized LASTINPUTINFO.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            // Not an interactive session: nobody is here to disturb.
            return u64::MAX;
        }
        // SAFETY: plain call with no arguments.
        let now = unsafe { GetTickCount() };
        u64::from(now.wrapping_sub(info.time)) / 1000
    }

    /// Every running process as (pid, parent pid, executable name).
    pub fn process_table() -> Vec<(u32, u32, String)> {
        // SAFETY: the snapshot handle is checked, used only by the Process32 calls, and closed before returning.
        unsafe {
            let snap = CreateToolhelp32Snapshot(SNAPSHOT_PROCESSES, 0);
            if snap.is_null() || snap as usize == INVALID_HANDLE {
                return Vec::new();
            }
            let mut entry: ProcessEntry = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry>() as u32;
            let mut found = Vec::new();
            let mut more = Process32FirstW(snap, &mut entry) != 0;
            while more {
                let len = entry.exe.iter().position(|c| *c == 0).unwrap_or(entry.exe.len());
                found.push((entry.pid, entry.parent, String::from_utf16_lossy(&entry.exe[..len])));
                more = Process32NextW(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
            found
        }
    }

    fn running(games: &[String]) -> Vec<String> {
        if games.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<String> = Vec::new();
        for (_, _, name) in process_table() {
            if let Some(g) = games.iter().find(|g| g.eq_ignore_ascii_case(&name))
                && !found.contains(g)
            {
                found.push(g.clone());
            }
        }
        found
    }

    #[repr(C)]
    struct CounterItem {
        name: *const u16,
        status: u32,
        value: i64,
    }

    #[link(name = "pdh")]
    unsafe extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut isize) -> i32;
        fn PdhAddEnglishCounterW(query: isize, path: *const u16, user: usize, counter: *mut isize) -> i32;
        fn PdhCollectQueryData(query: isize) -> i32;
        fn PdhGetFormattedCounterArrayW(counter: isize, format: u32, size: *mut u32, count: *mut u32, items: *mut u64) -> i32;
        fn PdhCloseQuery(query: isize) -> i32;
    }

    const PDH_FMT_LARGE: u32 = 0x400;
    const PDH_MORE_DATA: i32 = 0x800007D2_u32 as i32;

    /// Video memory per process as (pid, MB), from the "Local Usage" counter of "GPU Process Memory". The "Dedicated
    /// Usage" counter beside it is not used because it can report hundreds of gigabytes for one program. Several
    /// adapter instances of one pid are summed. Each call runs a fresh query, so processes that started since the last
    /// reading are included.
    pub fn vram_holders() -> Vec<(u32, u64)> {
        let path: Vec<u16> = "\\GPU Process Memory(*)\\Local Usage".encode_utf16().chain(Some(0)).collect();
        // SAFETY: every handle is checked before use and the query is closed on every path out; the item buffer is sized by
        // PDH itself (the first call reports the size, the second fills a buffer of at least that many bytes, 8-aligned).
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return Vec::new();
            }
            let mut counter: isize = 0;
            let mut rows: Vec<(u32, u64)> = Vec::new();
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) == 0 && PdhCollectQueryData(query) == 0 {
                let (mut size, mut count) = (0u32, 0u32);
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, std::ptr::null_mut()) == PDH_MORE_DATA {
                    let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
                    if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, buf.as_mut_ptr()) == 0 {
                        let items = std::slice::from_raw_parts(buf.as_ptr() as *const CounterItem, count as usize);
                        let mut by_pid: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
                        for item in items {
                            if (item.status != 0 && item.status != 1) || item.name.is_null() {
                                continue;
                            }
                            let mut len = 0;
                            while *item.name.add(len) != 0 && len < 256 {
                                len += 1;
                            }
                            let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.name, len));
                            if let Some(pid) = super::pid_of_instance(&name) {
                                *by_pid.entry(pid).or_default() += (item.value.max(0) as u64) / (1 << 20);
                            }
                        }
                        rows = by_pid.into_iter().collect();
                    }
                }
            }
            PdhCloseQuery(query);
            rows
        }
    }

    pub struct Sensors;

    impl super::Sensors for Sensors {
        fn sample(&self, games: &[String]) -> Sample {
            let (free, total) = vram().map_or((None, None), |(f, t)| (Some(f), Some(t)));
            Sample { idle_secs: idle_secs(), games: running(games), vram_free_mb: free, vram_total_mb: total, vram_cogitator_mb: crate::vram::read().process_mb(std::process::id()), ram_free_mb: crate::platform::available_ram_mb(), commit_free_mb: crate::platform::available_commit_mb() }
        }

        fn vram_holders(&self) -> Vec<(u32, u64)> {
            vram_holders()
        }

        fn process_vram_mb(&self, pid: u32) -> Option<u64> {
            crate::vram::read().process_mb(pid)
        }
    }
}

/// (free, total) MB from the amdgpu driver's `mem_info_vram_total` and `mem_info_vram_used` files (bytes), for the card
/// under `drm_root` with the most memory. Integrated GPUs that borrow system memory report a small carve-out, so
/// they come out as small cards, which is what they are for a model.
#[cfg(any(target_os = "linux", test))]
fn amdgpu_vram(drm_root: &std::path::Path) -> Option<(u64, u64)> {
    let read = |dir: &std::path::Path, name: &str| -> Option<u64> { std::fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok() };
    std::fs::read_dir(drm_root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let dir = e.path().join("device");
            let total = read(&dir, "mem_info_vram_total")?;
            let used = read(&dir, "mem_info_vram_used")?;
            (total > 0).then(|| (total.saturating_sub(used) / (1 << 20), total / (1 << 20)))
        })
        .max_by_key(|(_, total)| *total)
}

/// The part of a /proc/<pid>/stat line this gate needs: the parent pid and the command name. The name sits in
/// parentheses and may itself hold spaces and parentheses, so the last `)` ends it.
#[cfg(any(target_os = "linux", test))]
fn parse_stat(stat: &str) -> Option<(u32, String)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_string();
    let parent = stat.get(close + 1..)?.split_whitespace().nth(1)?.parse().ok()?;
    Some((parent, name))
}

/// The NUL-separated words of /proc/<pid>/cmdline, which is empty for a kernel thread.
#[cfg(any(target_os = "linux", test))]
fn split_cmdline(raw: &[u8]) -> Vec<String> {
    raw.split(|b| *b == 0).filter(|w| !w.is_empty()).map(|w| String::from_utf8_lossy(w).into_owned()).collect()
}

/// Parses the output of `ps -axo pid=,ppid=,comm=` into (pid, parent pid, command file name). Lines that do not
/// describe a process are skipped.
#[cfg(any(not(any(windows, target_os = "linux")), test))]
fn parse_ps(text: &str) -> Vec<(u32, u32, String)> {
    text.lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
            let (parent, command) = rest.trim_start().split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, parent.parse().ok()?, base_name(command.trim()).to_string()))
        })
        .collect()
}

/// Parses the output of `ps -axo pid=,rss=` into (pid, MB). `ps` reports resident size in KB.
#[cfg(any(not(any(windows, target_os = "linux")), test))]
fn parse_rss(text: &str) -> Vec<(u32, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?.parse().ok()?, words.next()?.parse::<u64>().ok()? / 1024))
        })
        .collect()
}

/// The file name of a path written with either kind of separator, since a Windows game under Wine shows its own.
#[cfg(any(not(windows), test))]
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The Steam app id when this command line is Steam launching a game (`reaper SteamLaunch AppId=<n> -- <game>`).
/// Steam's helper processes run all day, so only a launch counts as a game being played.
#[cfg(any(target_os = "linux", test))]
fn steam_app(args: &[String]) -> Option<&str> {
    if base_name(args.first()?) != "reaper" || !args.iter().any(|a| a == "SteamLaunch") {
        return None;
    }
    args.iter().find_map(|a| a.strip_prefix("AppId=")).filter(|id| !id.is_empty() && *id != "0")
}

/// Names the game a process is, if it is one: a Steam launch, or a configured executable that is its command name or
/// the file name of any word on its command line (which finds a Windows game under Wine or Proton).
#[cfg(any(target_os = "linux", test))]
fn game_label(comm: &str, args: &[String], games: &[String]) -> Option<String> {
    if let Some(id) = steam_app(args) {
        return Some(format!("a Steam game (AppId {id})"));
    }
    games
        .iter()
        .find(|g| g.eq_ignore_ascii_case(comm) || args.iter().any(|a| g.eq_ignore_ascii_case(base_name(a))))
        .cloned()
}

#[cfg(target_os = "linux")]
mod system {
    use super::Sample;

    pub use super::nvml::gpu_name;

    /// Video memory as (free, total) MB: NVML for an NVIDIA card, else the amdgpu driver's counters in sysfs (an AMD card
    /// is what a handheld or a Bazzite desktop usually has), picking the card with the most memory.
    pub fn vram() -> Option<(u64, u64)> {
        super::nvml::vram().or_else(|| super::amdgpu_vram(std::path::Path::new("/sys/class/drm")))
    }

    /// Video memory by pid on Linux. None when the figures are unavailable, including inside a container, where the
    /// NVIDIA driver reports process ids that are not visible here.
    pub fn gpu_process_memory() -> Option<std::collections::HashMap<u32, u64>> {
        let used = super::nvml::processes()?;
        used.keys().any(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists()).then_some(used)
    }

    pub fn vram_holders() -> Vec<(u32, u64)> {
        gpu_process_memory().map(|used| used.into_iter().collect()).unwrap_or_default()
    }

    fn pids() -> Vec<(u32, std::path::PathBuf)> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        dir.flatten().filter_map(|e| Some((e.file_name().to_str()?.parse().ok()?, e.path()))).collect()
    }

    /// Every running process as (pid, parent pid, command name).
    pub fn process_table() -> Vec<(u32, u32, String)> {
        pids()
            .into_iter()
            .filter_map(|(pid, path)| {
                let (parent, name) = super::parse_stat(&std::fs::read_to_string(path.join("stat")).ok()?)?;
                Some((pid, parent, name))
            })
            .collect()
    }

    fn running(games: &[String]) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for (_, path) in pids() {
            let Ok(raw) = std::fs::read(path.join("cmdline")) else { continue };
            let args = super::split_cmdline(&raw);
            if args.is_empty() {
                continue;
            }
            let comm = std::fs::read_to_string(path.join("comm")).unwrap_or_default();
            if let Some(label) = super::game_label(comm.trim(), &args, games)
                && !found.contains(&label)
            {
                found.push(label);
            }
        }
        found
    }

    /// A Linux box is read for its games, video memory and RAM. Nobody's keyboard is watched (a Wayland session offers
    /// no portable idle clock), so the person is never "present": only a game or the owner's pause holds work back.
    pub struct Sensors;

    impl super::Sensors for Sensors {
        fn sample(&self, games: &[String]) -> Sample {
            let (free, total) = vram().map_or((None, None), |(f, t)| (Some(f), Some(t)));
            Sample { idle_secs: u64::MAX, games: running(games), vram_free_mb: free, vram_total_mb: total, vram_cogitator_mb: crate::vram::read().process_mb(std::process::id()), ram_free_mb: crate::platform::available_ram_mb(), commit_free_mb: crate::platform::available_commit_mb() }
        }

        fn vram_holders(&self) -> Vec<(u32, u64)> {
            vram_holders()
        }

        fn process_vram_mb(&self, pid: u32) -> Option<u64> {
            crate::vram::read().process_mb(pid)
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    use super::Sample;

    pub fn gpu_name() -> Option<String> {
        None
    }

    pub fn process_table() -> Vec<(u32, u32, String)> {
        crate::platform::command_text("ps", &["-axo", "pid=,ppid=,comm="]).map(|text| super::parse_ps(&text)).unwrap_or_default()
    }

    pub fn vram() -> Option<(u64, u64)> {
        None
    }

    /// Only Windows and Linux machines are gated for games and presence, so elsewhere the gate never holds work for a
    /// person. A Mac still reports its memory: with unified memory the one free-memory figure is both the RAM and the
    /// "video" memory a model's weights can use.
    pub struct Sensors;

    pub fn vram_holders() -> Vec<(u32, u64)> {
        crate::platform::command_text("ps", &["-axo", "pid=,rss="]).map(|text| super::parse_rss(&text)).unwrap_or_default()
    }

    impl super::Sensors for Sensors {
        fn sample(&self, _games: &[String]) -> Sample {
            let free = crate::platform::available_ram_mb();
            let total = Some(crate::platform::detect().ram_mb).filter(|t| *t > 0);
            Sample { idle_secs: u64::MAX, games: Vec::new(), vram_free_mb: free, vram_total_mb: total.filter(|_| free.is_some()), vram_cogitator_mb: None, ram_free_mb: free, commit_free_mb: None }
        }

        fn vram_holders(&self) -> Vec<(u32, u64)> {
            vram_holders()
        }

        fn unified_memory(&self) -> bool {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn pressure_budget_uses_measured_memory_including_elastic_engines_or_the_ledger() {
        let memory = PressureMemory { free_mb: Some(3000), total_mb: Some(16000), measured_cogitator_mb: Some(2000), loaded_mb: 6000, headroom_mb: 1000 };
        assert_eq!(pressure_budget(memory), Some(PressureBudget { external_mb: 11000, budget_mb: 4000, over_budget: true }));
        assert_eq!(pressure_budget(PressureMemory { measured_cogitator_mb: None, ..memory }), Some(PressureBudget { external_mb: 7000, budget_mb: 8000, over_budget: false }));
        assert_eq!(pressure_budget(PressureMemory { measured_cogitator_mb: Some(8000), ..memory }), Some(PressureBudget { external_mb: 5000, budget_mb: 10000, over_budget: false }));
    }

    #[test]
    fn pressure_budget_requires_a_sensor_and_reserves_headroom_without_underflow() {
        let memory = PressureMemory { free_mb: Some(500), total_mb: Some(16000), measured_cogitator_mb: None, loaded_mb: 6000, headroom_mb: 1000 };
        assert_eq!(pressure_budget(memory), Some(PressureBudget { external_mb: 9500, budget_mb: 5500, over_budget: true }));
        assert!(pressure_budget(PressureMemory { free_mb: None, ..memory }).is_none());
        assert!(pressure_budget(PressureMemory { total_mb: None, ..memory }).is_none());
        assert_eq!(pressure_budget(PressureMemory { headroom_mb: 20000, ..memory }).unwrap().budget_mb, 0);
        assert_eq!(pressure_budget(PressureMemory { free_mb: Some(0), measured_cogitator_mb: Some(u64::MAX), ..memory }).unwrap().external_mb, 0);
    }

    #[test]
    fn pressure_status_reports_budget_independently_of_shedding() {
        for pressure_shed in [false, true] {
            for (loaded_mb, over_budget) in [(6000, true), (4000, false), (3000, false)] {
                let sample = Sample { idle_secs: 900, vram_free_mb: Some(3000), vram_total_mb: Some(16000), vram_cogitator_mb: Some(2000), ..Default::default() };
                let cfg = GateConfig { pressure_shed, vram_headroom_mb: 1000, ..Default::default() };
                let gate = Gate::with_sensors(cfg, Box::new(Fixed(Arc::new(Mutex::new(sample)))));
                let status = serde_json::to_value(gate.pressure_status(loaded_mb)).unwrap();
                assert_eq!(status["active"], false);
                assert_eq!(status["over_budget"], over_budget);
                assert_eq!(status["shedding_enabled"], pressure_shed);
                assert_eq!(status["loaded_mb"], loaded_mb);
                assert_eq!(status["budget_mb"], 4000);
                assert_eq!(status["external_mb"], 11000);
                if !pressure_shed {
                    assert!(status.get("since_secs").is_none());
                    assert!(gate.pressure_refusal(loaded_mb, 4000, 0, true).is_none());
                }
            }
        }
    }

    #[test]
    fn pressure_without_a_sensor_never_holds_a_load_and_omits_unknown_figures() {
        let sample = Sample { idle_secs: 900, ..Default::default() };
        let gate = Gate::with_sensors(GateConfig::default(), Box::new(Fixed(Arc::new(Mutex::new(sample)))));
        assert!(gate.pressure_refusal(6000, 4000, 0, true).is_none());
        let status = serde_json::to_value(gate.pressure_status(6000)).unwrap();
        assert_eq!(status["active"], false);
        assert_eq!(status["over_budget"], false);
        assert_eq!(status["shedding_enabled"], true);
        for field in ["external_mb", "budget_mb", "since_secs"] {
            assert!(status.get(field).is_none());
        }
    }

    #[test]
    fn pressure_hysteresis_requires_continuous_hold_and_clear_intervals() {
        let mut pressure = PressureState::default();
        let start = Instant::now();
        let hold = Duration::from_secs(10);
        let clear = Duration::from_secs(30);
        let mut update = |seconds, holds| {
            pressure.update(start + Duration::from_secs(seconds), holds, hold, clear);
            pressure.active
        };
        assert!(!update(0, true));
        assert!(!update(9, true));
        assert!(!update(9, false));
        assert!(!update(10, true));
        assert!(!update(19, true));
        assert!(update(20, true));
        assert!(update(21, false));
        assert!(update(50, false));
        assert!(update(50, true));
        assert!(update(51, false));
        assert!(!update(81, false));
    }

    #[test]
    fn an_amd_card_is_read_from_sysfs_and_the_biggest_one_wins() {
        let root = std::env::temp_dir().join(format!("cogitator-drm-{}", std::process::id()));
        let card = |name: &str, total_mb: u64, used_mb: u64| {
            let dir = root.join(name).join("device");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("mem_info_vram_total"), format!("{}\n", total_mb << 20)).unwrap();
            std::fs::write(dir.join("mem_info_vram_used"), format!("{}\n", used_mb << 20)).unwrap();
        };
        card("card0", 512, 100);
        card("card1", 16384, 4096);
        std::fs::create_dir_all(root.join("card1-DP-1")).unwrap();
        assert_eq!(amdgpu_vram(&root), Some((12288, 16384)));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(amdgpu_vram(&root), None);
    }

    #[test]
    fn a_game_that_vanishes_for_a_moment_keeps_the_gate_shut_until_the_holdoff_passes() {
        let cell = Arc::new(Mutex::new(Sample { idle_secs: 900, games: vec!["a Steam game (AppId 1)".into()], ..Sample::default() }));
        let cfg = GateConfig { idle_secs: 300, vram_headroom_mb: 0, games: Vec::new(), game_holdoff_secs: 2, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
        let g = Gate::with_sensors(cfg, Box::new(Fixed(cell.clone())));
        assert!(g.check(Class::Normal, 0, false).is_err(), "the game is seen");

        // The launcher's game process is gone between two launch steps.
        cell.lock().unwrap().games.clear();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(g.check(Class::Normal, 0, false).is_err(), "a gap shorter than the hold-off is not an exit");
        assert!(g.forces_unload().is_some() && g.media_hold().is_some(), "every path that asks about a game agrees");

        // It reappears, which restarts the hold-off from this sighting.
        cell.lock().unwrap().games = vec!["a Steam game (AppId 1)".into()];
        std::thread::sleep(Duration::from_millis(1100));
        assert!(g.check(Class::Normal, 0, false).is_err());
        cell.lock().unwrap().games.clear();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(g.check(Class::Normal, 0, false).is_err(), "still inside the hold-off that the second sighting started");

        std::thread::sleep(Duration::from_millis(2100));
        assert!(g.check(Class::Normal, 0, false).is_ok(), "past the hold-off the gate opens again");
        assert!(g.forces_unload().is_none());
    }

    #[test]
    fn a_holdoff_of_zero_opens_the_gate_as_soon_as_the_game_is_gone() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().games = vec!["Game.exe".into()];
        assert!(g.check(Class::Normal, 0, false).is_err());
        cell.lock().unwrap().games.clear();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(g.check(Class::Normal, 0, false).is_ok());
    }

    struct Fixed(Arc<Mutex<Sample>>);

    impl Sensors for Fixed {
        fn sample(&self, _games: &[String]) -> Sample {
            self.0.lock().unwrap().clone()
        }
    }

    #[test]
    fn a_gpu_counter_instance_name_gives_its_pid() {
        assert_eq!(pid_of_instance("pid_1234_luid_0x00000000_0x0000F2B1_phys_0"), Some(1234));
        assert_eq!(pid_of_instance("pid_7_luid_0x0_0x1_phys_1"), Some(7));
        assert_eq!(pid_of_instance("luid_0x00000000_0x0000F2B1_phys_0"), None);
        assert_eq!(pid_of_instance("pid_x_luid"), None);
    }

    #[test]
    fn holders_add_up_by_program_skip_cogitator_and_its_engines_and_drop_the_small() {
        let table: Vec<(u32, u32, String)> = vec![
            (1, 0, "System".into()),
            (10, 1, "cogitator.exe".into()),
            (11, 10, "llama-server.exe".into()),
            (12, 11, "worker.exe".into()),
            (20, 1, "chrome.exe".into()),
            (21, 20, "chrome.exe".into()),
            (30, 1, "dwm.exe".into()),
            (40, 1, "notepad.exe".into()),
        ];
        let rows = [(10, 500), (11, 3400), (12, 200), (20, 700), (21, 900), (30, 2100), (40, 12), (99, 150)];
        let ranked = rank_holders(&rows, &table, 10);
        assert_eq!(
            ranked,
            vec![
                Holder { name: "dwm.exe".into(), mb: 2100 },
                Holder { name: "chrome.exe".into(), mb: 1600 },
                Holder { name: "process 99".into(), mb: 150 },
            ]
        );
        assert_eq!(holders_clause(&ranked), " (held by other programs: dwm.exe 2100 MB, chrome.exe 1600 MB, process 99 150 MB)");
        assert_eq!(holders_clause(&[]), "");
    }

    struct WithHolders(Arc<Mutex<Sample>>, Vec<(u32, u64)>);
    impl Sensors for WithHolders {
        fn sample(&self, _games: &[String]) -> Sample {
            self.0.lock().unwrap().clone()
        }
        fn vram_holders(&self) -> Vec<(u32, u64)> {
            self.1.clone()
        }
    }

    #[test]
    fn ps_output_becomes_a_process_table_and_holders() {
        let table = "    1     0 /sbin/launchd\n  512     1 /Applications/Big Editor.app/Contents/MacOS/Big Editor\n  777   512 helper\nnot a row\n";
        assert_eq!(parse_ps(table), vec![(1, 0, "launchd".into()), (512, 1, "Big Editor".into()), (777, 512, "helper".into())]);
        assert_eq!(parse_rss("    1   2048\n  512 3145728\nPID RSS\n"), vec![(1, 2), (512, 3072)]);
    }

    #[test]
    fn a_refusal_for_video_memory_names_the_biggest_holders() {
        let me = std::process::id();
        let cell = Arc::new(Mutex::new(Sample { idle_secs: 900, vram_free_mb: Some(3000), vram_total_mb: Some(16000), ..Sample::default() }));
        let cfg = GateConfig { idle_secs: 300, vram_headroom_mb: 0, games: Vec::new(), game_holdoff_secs: 2, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
        // Our own process is skipped by pid; an unknown pid is named by number.
        let g = Gate::with_sensors(cfg, Box::new(WithHolders(cell, vec![(me, 5000), (4_000_000, 2400)])));
        let why = g.check(Class::Normal, 8000, false).unwrap_err();
        assert!(why.contains("only 3000 MB of video memory is free"), "{why}");
        assert!(why.contains("(held by other programs: process 4000000 2400 MB)"), "{why}");
        assert_eq!(g.status().vram_holders, vec![Holder { name: "process 4000000".into(), mb: 2400 }]);
    }

    /// Reads the real counters; run by hand with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_live_gpu_counters_name_holders() {
        let rows = system::vram_holders();
        let ranked = rank_holders(&rows, &process_table(), std::process::id());
        eprintln!("{ranked:#?}");
        assert!(!rows.is_empty(), "no counters were read");
    }

    fn gate(sample: Sample) -> (Gate, Arc<Mutex<Sample>>) {
        let cell = Arc::new(Mutex::new(sample));
        let cfg = GateConfig { idle_secs: 300, vram_headroom_mb: 3000, games: vec!["Game.exe".into()], game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
        (Gate::with_sensors(cfg, Box::new(Fixed(cell.clone()))), cell)
    }

    fn quiet() -> Sample {
        Sample { idle_secs: 900, games: Vec::new(), vram_free_mb: Some(13000), vram_total_mb: Some(16303), vram_cogitator_mb: None, ram_free_mb: Some(40000), ..Sample::default() }
    }

    fn words(line: &str) -> Vec<String> {
        split_cmdline(line.replace(' ', "\0").as_bytes())
    }

    #[test]
    fn a_stat_line_gives_the_parent_and_a_command_name_that_may_hold_parentheses() {
        assert_eq!(parse_stat("4242 (llama-server) S 1 4242 4242 0 -1"), Some((1, "llama-server".to_string())));
        assert_eq!(parse_stat("77 (Web Content (gpu)) R 3100 77 77 0"), Some((3100, "Web Content (gpu)".to_string())));
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn a_steam_launch_is_a_game_but_steams_helpers_are_not() {
        let games: Vec<String> = Vec::new();
        let launch = words("/home/x/.local/share/Steam/ubuntu12_32/reaper SteamLaunch AppId=1245620 -- /home/x/proton waitforexitandrun Game.exe");
        assert_eq!(game_label("reaper", &launch, &games).as_deref(), Some("a Steam game (AppId 1245620)"));
        assert_eq!(game_label("steam", &words("/usr/lib/steam/steam -steamdeck"), &games), None);
        assert_eq!(game_label("steamwebhelper", &words("steamwebhelper -lang=en_US"), &games), None);
        assert_eq!(game_label("reaper", &words("reaper SteamLaunch AppId=0 --"), &games), None);
        assert_eq!(game_label("reaper", &words("reaper something else"), &games), None);
    }

    #[test]
    fn a_configured_game_matches_its_command_name_or_any_file_name_on_its_command_line() {
        let games = vec!["Game.exe".to_string(), "retroarch".to_string()];
        assert_eq!(game_label("retroarch", &words("/usr/bin/retroarch -f"), &games).as_deref(), Some("retroarch"));
        assert_eq!(game_label("wine64-preloader", &words("Z:\\games\\Game.exe"), &games).as_deref(), Some("Game.exe"));
        assert_eq!(game_label("proton", &words("proton run /games/game.EXE"), &games).as_deref(), Some("Game.exe"));
        assert_eq!(game_label("bash", &words("bash -c ./build-games.sh"), &games), None);
        assert_eq!(game_label("kworker", &[], &games), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_sensors_read_this_process_from_proc() {
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let s = system::Sensors.sample(&[me.clone(), "no-such-game".to_string()]);
        assert_eq!(s.games, vec![me], "a configured name that is running is found, one that is not is ignored");
        assert!(s.ram_free_mb.is_some());
        assert_eq!(s.idle_secs, u64::MAX, "nobody's keyboard is watched on Linux");
        assert!(process_table().iter().any(|(pid, _, _)| *pid == std::process::id()));
    }

    #[test]
    fn headroom_defaults_to_a_sixteenth_of_the_card_and_a_set_value_replaces_it() {
        let mut cfg = GateConfig { idle_secs: 300, vram_headroom_mb: 0, games: Vec::new(), game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
        assert_eq!(cfg.headroom_mb(Some(16384)), 1024);
        assert_eq!(cfg.headroom_mb(Some(10240)), 640);
        assert_eq!(cfg.headroom_mb(None), 0);
        cfg.vram_headroom_mb = 1500;
        assert_eq!(cfg.headroom_mb(Some(16384)), 1500);
    }

    #[test]
    fn a_quiet_machine_with_room_lets_everyone_load() {
        let (g, _) = gate(quiet());
        assert!(g.check(Class::Low, 7000, false).is_ok());
        assert!(g.check(Class::Normal, 7000, false).is_ok());
    }

    #[test]
    fn a_pause_closes_the_gate_to_everyone_and_unloads_until_it_ends() {
        let (g, _) = gate(quiet());
        assert!(g.paused_for().is_none() && g.forces_unload().is_none());
        g.pause(Duration::from_secs(3600));
        let left = g.paused_for().unwrap();
        assert!(left > Duration::from_secs(3590) && left <= Duration::from_secs(3600));
        assert!(g.check(Class::Normal, 0, true).unwrap_err().contains("paused"));
        assert!(g.check(Class::Low, 0, false).is_err());
        assert!(g.forces_unload().unwrap().contains("60 more min"));
        let status = g.status();
        assert!(!status.open_for_interactive && status.paused_secs.is_some());
        g.resume();
        assert!(g.check(Class::Normal, 7000, false).is_ok() && g.status().paused_secs.is_none());
        g.pause(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert!(g.paused_for().is_none(), "a pause that ran out is gone");
        assert!(g.check(Class::Normal, 7000, false).is_ok());
    }

    #[test]
    fn a_person_at_the_keyboard_holds_background_work_back_even_from_a_loaded_engine() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().idle_secs = 10;
        g.last.lock().unwrap().take();
        assert!(g.check(Class::Low, 7000, false).is_err());
        assert!(g.check(Class::Low, 7000, true).is_err());
        assert!(g.check(Class::Normal, 7000, false).is_ok());
        let status = g.status();
        assert!(!status.open_for_background && status.open_for_interactive);
        assert_eq!(status.opens_in_secs, Some(290));
    }

    fn plan(g: &Gate, cell: &Arc<Mutex<Sample>>, edit: impl FnOnce(&mut Sample), class: Class, loaded: bool) -> MediaPlan {
        edit(&mut cell.lock().unwrap());
        g.last.lock().unwrap().take();
        g.media_plan(class, loaded, 9000, 4096)
    }

    #[test]
    fn media_work_runs_full_on_a_quiet_machine_and_gentle_beside_a_person() {
        let (g, cell) = gate(quiet());
        assert_eq!(plan(&g, &cell, |_| {}, Class::Low, false), MediaPlan::Full);
        assert_eq!(plan(&g, &cell, |s| s.idle_secs = 10, Class::Low, false), MediaPlan::Gentle);
        assert_eq!(plan(&g, &cell, |s| s.idle_secs = 299, Class::Low, true), MediaPlan::Gentle, "five minutes of quiet is the edge");
        assert_eq!(plan(&g, &cell, |s| s.idle_secs = 300, Class::Low, true), MediaPlan::Full);
        assert_eq!(plan(&g, &cell, |s| s.idle_secs = 10, Class::Normal, false), MediaPlan::Full, "a job a person started and waits on");
    }

    #[test]
    fn a_game_or_a_pause_holds_media_work_whatever_its_class() {
        let (g, cell) = gate(quiet());
        let held = plan(&g, &cell, |s| s.games = vec!["Game.exe".into()], Class::Normal, true);
        assert!(matches!(&held, MediaPlan::Held(why) if why.contains("Game.exe")), "{held:?}");
        assert!(g.media_hold().is_some());
        plan(&g, &cell, |s| s.games.clear(), Class::Normal, true);
        assert!(g.media_hold().is_none());
        g.pause(Duration::from_secs(600));
        assert!(matches!(g.media_plan(Class::Normal, true, 9000, 4096), MediaPlan::Held(why) if why.contains("paused")));
        assert!(g.media_hold().is_some());
    }

    #[test]
    fn a_cold_start_waits_for_memory_but_a_loaded_engine_does_not() {
        let (g, cell) = gate(quiet());
        let few_ram = |s: &mut Sample| s.ram_free_mb = Some(12000);
        assert!(matches!(plan(&g, &cell, few_ram, Class::Normal, false), MediaPlan::Held(why) if why.contains("12000 MB of memory")));
        assert_eq!(plan(&g, &cell, |_| {}, Class::Normal, true), MediaPlan::Full, "it already holds its share");
        let few_vram = |s: &mut Sample| (s.ram_free_mb, s.vram_free_mb) = (Some(40000), Some(2000));
        assert!(matches!(plan(&g, &cell, few_vram, Class::Normal, false), MediaPlan::Held(why) if why.contains("video memory")));
        let unreadable = |s: &mut Sample| (s.ram_free_mb, s.vram_free_mb) = (None, None);
        assert_eq!(plan(&g, &cell, unreadable, Class::Normal, false), MediaPlan::Full, "no reading is not a reason to hold");
    }

    #[test]
    fn a_running_game_closes_the_gate_to_every_caller() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().games = vec!["Game.exe".into()];
        g.last.lock().unwrap().take();
        assert!(g.check(Class::Normal, 100, true).is_err());
        assert!(g.check(Class::Low, 100, false).is_err());
        assert!(g.forces_unload().is_some());
    }

    #[test]
    fn memory_an_idle_engine_would_give_up_counts_toward_a_load_but_the_desktops_share_does_not() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().vram_free_mb = Some(1600);
        g.last.lock().unwrap().take();
        assert!(g.check(Class::Normal, 7200, false).is_err(), "nothing to reclaim");
        assert!(g.check_reclaiming(Class::Normal, 7200, false, 9000).is_ok(), "the idle model's memory is available");
        assert!(g.check_reclaiming(Class::Normal, 7200, false, 3000).is_err(), "still short, even after the eviction");
    }

    #[test]
    fn too_little_free_video_memory_refuses_a_load_but_not_a_loaded_engine() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().vram_free_mb = Some(9000);
        g.last.lock().unwrap().take();
        assert!(g.check(Class::Normal, 7000, false).is_err());
        assert!(g.check(Class::Normal, 7000, true).is_ok());
        assert!(g.check(Class::Normal, 5000, false).is_ok());
        assert!(g.forces_unload().is_none());
        cell.lock().unwrap().vram_free_mb = Some(2000);
        g.last.lock().unwrap().take();
        assert!(g.forces_unload().is_some());
    }
}
