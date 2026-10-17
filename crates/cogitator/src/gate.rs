//! The load gate: keeps a desktop GPU for the person at it.
//!
//! An engine marked `gated` loads only while the machine is quiet. Background (low-class) callers wait until
//! the person has been away for `idle_secs`; everyone waits while a game runs and while loading would leave less
//! than `vram_headroom_mb` of video memory free. A request the gate refuses falls to the next member of its
//! role chain, so work moves to another machine instead of queueing here.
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
    /// RAM available to a new program in MB; absent where it cannot be read.
    pub ram_free_mb: Option<u64>,
}

/// How a media job may use the machine right now (D-72). The gate decides; the queue acts on it.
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
    pub sample: Sample,
}

pub struct Gate {
    cfg: GateConfig,
    sensors: Box<dyn Sensors>,
    last: Mutex<Option<(Instant, Sample)>>,
    paused_until: Mutex<Option<Instant>>,
}

impl Gate {
    pub fn new(cfg: GateConfig) -> Self {
        Self::with_sensors(cfg, Box::new(system::Sensors))
    }

    pub fn with_sensors(cfg: GateConfig, sensors: Box<dyn Sensors>) -> Self {
        Self { cfg, sensors, last: Mutex::new(None), paused_until: Mutex::new(None) }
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

    pub fn sample(&self) -> Sample {
        let mut last = self.last.lock().unwrap();
        if let Some((at, s)) = last.as_ref()
            && at.elapsed() < SAMPLE_TTL
        {
            return s.clone();
        }
        let s = self.sensors.sample(&self.cfg.games);
        *last = Some((Instant::now(), s.clone()));
        s
    }

    /// Whether a gated engine needing `need_mb` of video memory may serve a request of this class. `loaded` says the
    /// engine is already running, which never needs memory but is still refused to a background caller while the
    /// person is present, so a steady trickle of background work cannot keep it loaded.
    pub fn check(&self, class: Class, need_mb: u64, loaded: bool) -> Result<(), String> {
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
            && free < need_mb + self.cfg.vram_headroom_mb
        {
            return Err(format!("only {free} MB of video memory is free and loading needs {need_mb} MB plus {} MB for the desktop", self.cfg.vram_headroom_mb));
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
        (free < self.cfg.vram_headroom_mb).then(|| format!("only {free} MB of video memory is free"))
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
                && free < self.cfg.vram_headroom_mb
            {
                return MediaPlan::Held(format!("only {free} MB of video memory is free and the desktop keeps {} MB", self.cfg.vram_headroom_mb));
            }
            if let Some(free) = s.ram_free_mb
                && free < need_mb + ram_floor_mb
            {
                return MediaPlan::Held(format!("only {free} MB of memory is available and starting the engine needs {need_mb} MB plus {ram_floor_mb} MB for the desktop"));
            }
        }
        if class == Class::Normal || s.idle_secs >= self.cfg.idle_secs { MediaPlan::Full } else { MediaPlan::Gentle }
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

#[cfg(windows)]
mod system {
    use super::Sample;
    use std::ffi::c_void;
    use std::sync::OnceLock;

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

    #[repr(C)]
    #[derive(Default)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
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
                let lib = libloading::Library::new("nvml.dll").ok()?;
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

    pub fn vram() -> Option<(u64, u64)> {
        let n = nvml()?;
        let mut m = NvmlMemory::default();
        // SAFETY: `device` came from NVML and `m` is a valid NVML memory struct.
        let rc = unsafe { (n.memory)(n.device as *mut c_void, &mut m) };
        (rc == 0).then_some((m.free / (1 << 20), m.total / (1 << 20)))
    }

    pub struct Sensors;

    impl super::Sensors for Sensors {
        fn sample(&self, games: &[String]) -> Sample {
            let (free, total) = vram().map_or((None, None), |(f, t)| (Some(f), Some(t)));
            Sample { idle_secs: idle_secs(), games: running(games), vram_free_mb: free, vram_total_mb: total, ram_free_mb: crate::platform::available_ram_mb() }
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::Sample;

    pub fn gpu_name() -> Option<String> {
        None
    }

    pub fn process_table() -> Vec<(u32, u32, String)> {
        Vec::new()
    }

    pub fn vram() -> Option<(u64, u64)> {
        None
    }

    /// Only the Windows desktop is gated; elsewhere the gate is always open.
    pub struct Sensors;

    impl super::Sensors for Sensors {
        fn sample(&self, _games: &[String]) -> Sample {
            Sample { idle_secs: u64::MAX, ..Sample::default() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Fixed(Arc<Mutex<Sample>>);

    impl Sensors for Fixed {
        fn sample(&self, _games: &[String]) -> Sample {
            self.0.lock().unwrap().clone()
        }
    }

    fn gate(sample: Sample) -> (Gate, Arc<Mutex<Sample>>) {
        let cell = Arc::new(Mutex::new(sample));
        let cfg = GateConfig { idle_secs: 300, vram_headroom_mb: 3000, games: vec!["Game.exe".into()], notify: false };
        (Gate::with_sensors(cfg, Box::new(Fixed(cell.clone()))), cell)
    }

    fn quiet() -> Sample {
        Sample { idle_secs: 900, games: Vec::new(), vram_free_mb: Some(13000), vram_total_mb: Some(16303), ram_free_mb: Some(40000) }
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
