//! Compares the ledger's plan, which is the sum of the memory figures in each engine's config, with the memory the GPU
//! reports in use. On NVIDIA cards, NVML gives the device total and free memory; on a Mac, `vm_stat` gives free
//! memory. Per-process video memory comes from performance counters on Windows, where WDDM hides it from NVML, and
//! from NVML's process lists on Linux with an NVIDIA card. From these readings the module lists what each engine
//! holds, what other programs hold, and where an engine differs from its config figure. Other GPUs, Macs, and Linux
//! containers give no per-process figures, so an engine there counts at its config figure, and a lease holder's use is
//! judged by how much other programs' memory grew. Figures are rounded to 16 MB so that small jitter does not read as
//! change.

use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// A drift smaller than this is noise: the larger of this floor and a fifth of the ledger figure.
const DRIFT_FLOOR_MB: u64 = 512;
/// Programs holding less than this are left out of the list.
const LISTED_MIN_MB: u64 = 64;
/// Other programs together holding this much, or more, earn a warning of their own.
const OUTSIDE_WARN_MB: u64 = 1024;
const LISTED_MAX: usize = 8;
/// What the desktop itself keeps on the GPU; listed, but not "another program" for the warning.
const DESKTOP: [&str; 13] = ["dwm.exe", "explorer.exe", "csrss.exe", "winlogon.exe", "textinputhost.exe", "gnome-shell", "kwin_wayland", "kwin_x11", "plasmashell", "gamescope", "gamescope-wl", "Xorg", "Xwayland"];

/// One raw look at the machine.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// (free, total) video memory of the first GPU in MB.
    pub device: Option<(u64, u64)>,
    /// Dedicated video memory by process id in MB; `None` when the counters cannot be read.
    pub usage: Option<HashMap<u32, u64>>,
    /// Every running process as (pid, parent pid, executable name).
    pub table: Vec<(u32, u32, String)>,
}

impl Reading {
    pub fn process_mb(&self, pid: u32) -> Option<u64> {
        let usage = self.usage.as_ref()?;
        Some(tree(&[pid], &self.table).iter().filter_map(|pid| usage.get(pid)).sum())
    }
}

/// An engine Cogitator started, with the figure the ledger holds for it.
#[derive(Debug, Clone)]
pub struct EngineProc {
    pub id: String,
    pub pid: u32,
    pub ledger_mb: u64,
    pub elastic: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Device {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct EngineVram {
    pub id: String,
    pub ledger_mb: u64,
    /// What the engine and its helper processes hold on the device; absent when per-process numbers cannot be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub real_mb: Option<u64>,
    /// Real minus ledger, in MB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift_mb: Option<i64>,
    pub elastic: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Consumer {
    pub name: String,
    pub mb: u64,
    /// How many processes of that name hold memory.
    pub count: u32,
    /// Part of the desktop (window manager, shell) rather than a program someone started.
    pub desktop: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct VramView {
    /// Absent when this machine has no readable NVIDIA GPU.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    /// Whether per-process numbers could be read; the lists below are empty when not.
    pub per_process: bool,
    pub ledger_used_mb: u64,
    /// What every Cogitator engine really holds together.
    pub cogitator_mb: u64,
    pub engines: Vec<EngineVram>,
    /// Programs that are not Cogitator's, largest first.
    pub others: Vec<Consumer>,
    /// What the device holds beyond Cogitator's engines: other programs, the desktop and the driver.
    pub outside_mb: u64,
    pub warnings: Vec<String>,
}

fn round16(mb: u64) -> u64 {
    (mb + 8) / 16 * 16
}

fn with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Every pid in the process trees rooted at `roots`.
pub(crate) fn tree(roots: &[u32], table: &[(u32, u32, String)]) -> HashSet<u32> {
    let mut seen: HashSet<u32> = roots.iter().copied().collect();
    loop {
        let before = seen.len();
        for (pid, parent, _) in table {
            if *pid != *parent && seen.contains(parent) {
                seen.insert(*pid);
            }
        }
        if seen.len() == before {
            return seen;
        }
    }
}

/// Sets a reading beside the ledger. Pure, so a test can feed it any machine.
pub fn analyse(reading: &Reading, engines: &[EngineProc], ledger_used_mb: u64, ledger_budget_mb: u64, own_pid: u32) -> VramView {
    let device = reading.device.map(|(free, total)| Device { total_mb: round16(total), used_mb: round16(total.saturating_sub(free)), free_mb: round16(free) });
    let mut warnings: Vec<String> = Vec::new();
    let mut rows: Vec<EngineVram> = Vec::new();
    let mut others: Vec<Consumer> = Vec::new();
    let mut cogitator_mb = 0u64;

    if let Some(usage) = &reading.usage {
        let mut claimed: HashSet<u32> = HashSet::new();
        claimed.insert(own_pid);
        for e in engines {
            let pids = tree(&[e.pid], &reading.table);
            let real: u64 = pids.iter().filter_map(|p| usage.get(p)).sum();
            claimed.extend(pids);
            cogitator_mb += real;
            let drift = real as i64 - e.ledger_mb as i64;
            let threshold = DRIFT_FLOOR_MB.max(e.ledger_mb / 5) as i64;
            // An engine on the CPU holds nothing on the device and is not a drift worth naming.
            if !e.elastic && real > 0 && drift.abs() > threshold {
                let word = if drift > 0 { "more" } else { "less" };
                warnings.push(format!("{} really holds {} MB of video memory; the ledger counts {} MB, which is {} MB {}.", e.id, with_commas(round16(real)), with_commas(e.ledger_mb), with_commas(round16(drift.unsigned_abs())), word));
            }
            rows.push(EngineVram { id: e.id.clone(), ledger_mb: e.ledger_mb, real_mb: Some(round16(real)), drift_mb: Some(round16(drift.unsigned_abs()) as i64 * drift.signum()), elastic: e.elastic });
        }
        let names: HashMap<u32, &str> = reading.table.iter().map(|(p, _, n)| (*p, n.as_str())).collect();
        let mut by_name: HashMap<String, (u64, u32)> = HashMap::new();
        for (pid, mb) in usage {
            if claimed.contains(pid) || *mb < LISTED_MIN_MB {
                continue;
            }
            let name = names.get(pid).map(|n| n.to_string()).unwrap_or_else(|| format!("process {pid}"));
            let slot = by_name.entry(name).or_insert((0, 0));
            slot.0 += mb;
            slot.1 += 1;
        }
        others = by_name
            .into_iter()
            .map(|(name, (mb, count))| {
                let desktop = DESKTOP.iter().any(|d| d.eq_ignore_ascii_case(&name));
                Consumer { name, mb: round16(mb), count, desktop }
            })
            .collect();
        others.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(&b.name)));
        others.truncate(LISTED_MAX);
    } else {
        rows = engines
            .iter()
            .map(|e| EngineVram { id: e.id.clone(), ledger_mb: e.ledger_mb, real_mb: None, drift_mb: None, elastic: e.elastic })
            .collect();
    }

    let outside_mb = device.as_ref().map_or(0, |d| d.used_mb.saturating_sub(round16(cogitator_mb)));
    let programs: Vec<&Consumer> = others.iter().filter(|o| !o.desktop).collect();
    let others_total: u64 = programs.iter().map(|o| o.mb).sum();
    if others_total >= OUTSIDE_WARN_MB {
        warnings.push(format!("Other programs hold {} MB of the GPU, led by {} at {} MB.", with_commas(others_total), programs[0].name, with_commas(programs[0].mb)));
    }
    if let Some(d) = &device {
        let ledger_free = ledger_budget_mb.saturating_sub(ledger_used_mb);
        if d.free_mb + DRIFT_FLOOR_MB < ledger_free {
            warnings.push(format!("The ledger counts {} MB free, but the GPU has only {} MB free.", with_commas(ledger_free), with_commas(d.free_mb)));
        }
    }

    VramView { device, per_process: reading.usage.is_some(), ledger_used_mb, cogitator_mb: round16(cogitator_mb), engines: rows, others, outside_mb, warnings }
}

#[cfg(windows)]
mod counters {
    //! Windows' "GPU Process Memory" performance counters, read through pdh.dll.

    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};

    #[repr(C)]
    struct FmtValue {
        status: u32,
        large: i64,
    }

    #[repr(C)]
    struct Item {
        name: *const u16,
        value: FmtValue,
    }

    const FMT_LARGE: u32 = 0x0000_0400;
    const MORE_DATA: u32 = 0x8000_07D2;

    type Open = unsafe extern "system" fn(*const u16, usize, *mut *mut c_void) -> u32;
    type Add = unsafe extern "system" fn(*mut c_void, *const u16, usize, *mut *mut c_void) -> u32;
    type Collect = unsafe extern "system" fn(*mut c_void) -> u32;
    type Array = unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut u32, *mut Item) -> u32;

    struct Pdh {
        _lib: libloading::Library,
        query: usize,
        counter: usize,
        collect: Collect,
        array: Array,
    }

    fn pdh() -> Option<&'static Mutex<Pdh>> {
        static PDH: OnceLock<Option<Mutex<Pdh>>> = OnceLock::new();
        PDH.get_or_init(|| {
            // SAFETY: these are pdh.dll's documented exports with their documented signatures; the library stays loaded with the struct.
            unsafe {
                let lib = libloading::Library::new("pdh.dll").ok()?;
                let open: libloading::Symbol<Open> = lib.get(b"PdhOpenQueryW\0").ok()?;
                let add: libloading::Symbol<Add> = lib.get(b"PdhAddEnglishCounterW\0").ok()?;
                let collect: libloading::Symbol<Collect> = lib.get(b"PdhCollectQueryData\0").ok()?;
                let array: libloading::Symbol<Array> = lib.get(b"PdhGetFormattedCounterArrayW\0").ok()?;
                let mut query: *mut c_void = std::ptr::null_mut();
                if open(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                let path: Vec<u16> = "\\GPU Process Memory(*)\\Local Usage".encode_utf16().chain(Some(0)).collect();
                let mut counter: *mut c_void = std::ptr::null_mut();
                if add(query, path.as_ptr(), 0, &mut counter) != 0 {
                    return None;
                }
                let (collect, array) = (*collect, *array);
                Some(Mutex::new(Pdh { _lib: lib, query: query as usize, counter: counter as usize, collect, array }))
            }
        })
        .as_ref()
    }

    /// Video memory in MB by process id, summed over every adapter a process uses. Read from the "Local Usage" counter
    /// because "Dedicated Usage" can report impossible figures.
    pub fn usage() -> Option<HashMap<u32, u64>> {
        let p = pdh()?.lock().ok()?;
        // SAFETY: the query and counter handles came from PDH and are only used under this lock; the buffer is sized by PDH's own answer.
        unsafe {
            if (p.collect)(p.query as *mut c_void) != 0 {
                return None;
            }
            let mut bytes: u32 = 0;
            let mut count: u32 = 0;
            let rc = (p.array)(p.counter as *mut c_void, FMT_LARGE, &mut bytes, &mut count, std::ptr::null_mut());
            if rc != MORE_DATA || bytes == 0 {
                return (rc == 0).then(HashMap::new);
            }
            // 8-byte aligned storage for the items and the name strings that follow them.
            let mut buf: Vec<u64> = vec![0; (bytes as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut Item;
            if (p.array)(p.counter as *mut c_void, FMT_LARGE, &mut bytes, &mut count, items) != 0 {
                return None;
            }
            let mut out: HashMap<u32, u64> = HashMap::new();
            for i in 0..count as usize {
                let item = &*items.add(i);
                if item.value.status != 0 && item.value.status != 0x0000_0001 {
                    continue;
                }
                let mut len = 0;
                while *item.name.add(len) != 0 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.name, len));
                // Instance names look like "pid_1234_luid_0x00000000_0x0000A8E9_phys_0".
                let Some(pid) = name.strip_prefix("pid_").and_then(|r| r.split('_').next()).and_then(|n| n.parse::<u32>().ok()) else { continue };
                *out.entry(pid).or_insert(0) += (item.value.large.max(0) as u64) >> 20;
            }
            Some(out)
        }
    }
}

#[cfg(target_os = "linux")]
mod counters {
    pub(super) use crate::gate::gpu_process_memory as usage;
}

#[cfg(not(any(windows, target_os = "linux")))]
mod counters {
    use std::collections::HashMap;

    pub fn usage() -> Option<HashMap<u32, u64>> {
        None
    }
}

static LAST: std::sync::Mutex<Option<(std::time::Instant, Reading)>> = std::sync::Mutex::new(None);

/// Drops the shared reading, for a caller that has just freed memory and needs to see the change.
pub fn forget() {
    *LAST.lock().unwrap() = None;
}

/// Reads the machine now; shared by every caller for two seconds so a busy stream does not hammer the counters.
pub fn read() -> Reading {
    use std::time::{Duration, Instant};
    let mut last = LAST.lock().unwrap();
    if let Some((at, r)) = last.as_ref()
        && at.elapsed() < Duration::from_secs(2)
    {
        return r.clone();
    }
    let r = Reading { device: crate::gate::device_memory_mb(), usage: counters::usage(), table: crate::gate::process_table() };
    *last = Some((Instant::now(), r.clone()));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<(u32, u32, String)> {
        vec![
            (10, 1, "cogitator.exe".into()),
            (20, 10, "llama-server.exe".into()),
            (21, 20, "llama-helper.exe".into()),
            (30, 1, "laya_lora_server.exe".into()),
            (40, 1, "chrome.exe".into()),
            (41, 1, "chrome.exe".into()),
            (50, 1, "dwm.exe".into()),
        ]
    }

    fn reading(usage: Option<Vec<(u32, u64)>>) -> Reading {
        Reading { device: Some((6000, 16300)), usage: usage.map(|u| u.into_iter().collect()), table: table() }
    }

    fn engine(id: &str, pid: u32, ledger: u64) -> EngineProc {
        EngineProc { id: id.into(), pid, ledger_mb: ledger, elastic: false }
    }

    #[test]
    fn measured_process_memory_includes_children_without_ledger_costs() {
        let r = reading(Some(vec![(10, 100), (20, 2000), (21, 500), (30, 6000)]));
        assert_eq!(r.process_mb(10), Some(2600));
        assert_eq!(r.process_mb(20), Some(2500));
        assert_eq!(r.process_mb(99), Some(0));
        assert_eq!(reading(None).process_mb(10), None);
    }

    #[test]
    fn an_engine_holding_more_than_its_ledger_figure_is_named_with_its_helpers_counted() {
        let r = reading(Some(vec![(20, 8000), (21, 520), (30, 5900), (40, 400), (41, 300), (50, 200)]));
        let v = analyse(&r, &[engine("gemma-12b", 20, 7000)], 7000, 14000, 10);
        let e = &v.engines[0];
        assert_eq!(e.real_mb, Some(8528));
        assert_eq!(e.drift_mb, Some(1520));
        assert!(v.warnings.iter().any(|w| w.contains("gemma-12b") && w.contains("8,528") && w.contains("more")), "{:?}", v.warnings);
    }

    #[test]
    fn other_programs_are_grouped_by_name_largest_first_and_the_big_one_earns_a_warning() {
        let r = reading(Some(vec![(20, 8000), (30, 5900), (40, 400), (41, 300), (50, 200)]));
        let v = analyse(&r, &[engine("gemma-12b", 20, 8000)], 8000, 14000, 10);
        assert_eq!(v.others[0], Consumer { name: "laya_lora_server.exe".into(), mb: 5904, count: 1, desktop: false });
        assert_eq!(v.others[1], Consumer { name: "chrome.exe".into(), mb: 704, count: 2, desktop: false });
        assert!(v.warnings.iter().any(|w| w.contains("laya_lora_server.exe")));
        assert_eq!(v.cogitator_mb, 8000);
    }

    #[test]
    fn a_ledger_that_matches_the_device_says_nothing() {
        let r = Reading { device: Some((7000, 16300)), usage: Some([(20, 7050)].into_iter().collect()), table: table() };
        let v = analyse(&r, &[engine("gemma-12b", 20, 7000)], 7000, 14000, 10);
        assert!(v.warnings.is_empty(), "{:?}", v.warnings);
    }

    #[test]
    fn the_ledger_claiming_room_the_device_does_not_have_is_flagged() {
        let r = Reading { device: Some((2000, 16300)), usage: Some([(20, 7000)].into_iter().collect()), table: table() };
        let v = analyse(&r, &[engine("gemma-12b", 20, 7000)], 7000, 14000, 10);
        assert!(v.warnings.iter().any(|w| w.contains("ledger counts 7,000 MB free") && w.contains("2,000")), "{:?}", v.warnings);
    }

    #[test]
    fn an_engine_on_the_cpu_and_a_guest_are_not_drift() {
        let mut r = reading(Some(vec![(20, 0), (30, 100)]));
        r.device = Some((12000, 16300));
        let mut guest = engine("guest", 30, 0);
        guest.elastic = true;
        let v = analyse(&r, &[engine("cpu-only", 20, 3000), guest], 3000, 14000, 10);
        assert!(v.warnings.is_empty(), "{:?}", v.warnings);
    }

    #[test]
    fn without_per_process_numbers_the_device_still_reports() {
        let v = analyse(&reading(None), &[engine("gemma-12b", 20, 7000)], 7000, 14000, 10);
        assert!(!v.per_process);
        assert_eq!(v.engines[0].real_mb, None);
        assert_eq!(v.device.as_ref().map(|d| d.free_mb), Some(6000));
        assert!(v.others.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn the_counters_answer_on_this_machine_when_there_is_a_gpu() {
        // A smoke test of the FFI: on a machine with the counter the answer holds this very process or at least parses.
        if let Some(map) = counters::usage() {
            // Reaching here without a panic is the check: the counter names parsed into process ids.
            let _ = map;
        }
    }
}
