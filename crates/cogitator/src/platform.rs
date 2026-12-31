//! What this machine is: its system, graphics backend, GPU name, system memory and whether the GPU shares that memory.
//!
//! The model browser needs it to say which formats a machine can run (MLX needs Apple silicon) and how much of a model can
//! sit in video memory versus system memory. The ledger view carries it, so a peer reports its own to the fleet.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Platform {
    /// `windows`, `macos` or `linux`.
    pub os: String,
    /// `x86_64` or `aarch64`.
    pub arch: String,
    /// `cuda`, `metal` or `cpu`: the graphics path the pinned llama.cpp build uses here.
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    /// Installed system memory in MB; 0 when it could not be read.
    pub ram_mb: u64,
    /// The GPU draws on system memory (Apple silicon), so there is no separate video memory to spill out of.
    pub unified: bool,
}

impl Platform {
    /// Apple silicon: the only hardware MLX models run on.
    pub fn is_apple_silicon(&self) -> bool {
        self.os == "macos" && self.arch == "aarch64"
    }
}

/// Reads this machine once; the answer cannot change while the service runs.
pub fn detect() -> Platform {
    static HERE: OnceLock<Platform> = OnceLock::new();
    HERE.get_or_init(read).clone()
}

fn read() -> Platform {
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    };
    let arch = if std::env::consts::ARCH == "aarch64" { "aarch64" } else { "x86_64" };
    let apple = os == "macos" && arch == "aarch64";
    let gpu_name = crate::gate::device_name();
    let backend = if apple {
        "metal"
    } else if gpu_name.is_some() {
        "cuda"
    } else {
        "cpu"
    };
    let gpu = if apple { command_text("sysctl", &["-n", "machdep.cpu.brand_string"]) } else { gpu_name };
    Platform { os: os.into(), arch: arch.into(), backend: backend.into(), gpu, ram_mb: system_ram_mb(), unified: apple }
}

pub(crate) fn command_text(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(windows)]
fn system_ram_mb() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the struct is zeroed, its length field is set as the API requires, and the call only fills it in.
    unsafe {
        let mut s: MEMORYSTATUSEX = std::mem::zeroed();
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut s) != 0 { s.ullTotalPhys / (1 << 20) } else { 0 }
    }
}

/// Memory the system can still commit, in MB. Only Windows enforces a commit limit that stops allocations, so other
/// systems report nothing.
#[cfg(windows)]
pub fn available_commit_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the struct is zeroed, its length field is set as the API requires, and the call only fills it in.
    unsafe {
        let mut s: MEMORYSTATUSEX = std::mem::zeroed();
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut s) != 0).then_some(s.ullAvailPageFile / (1 << 20))
    }
}

#[cfg(not(windows))]
pub fn available_commit_mb() -> Option<u64> {
    None
}

/// Private system memory of process `pid`, in MB. This is the amount the system gets back when the process exits.
#[cfg(windows)]
pub fn process_private_mb(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is checked and closed, and the struct is zeroed with its size passed as the API requires.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let read = K32GetProcessMemoryInfo(process, (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(), size) != 0;
        CloseHandle(process);
        read.then_some(counters.PrivateUsage as u64 / (1 << 20))
    }
}

#[cfg(target_os = "linux")]
pub fn process_private_mb(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kb = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)).and_then(|r| r.trim().trim_end_matches("kB").trim().parse::<u64>().ok());
    Some((kb("RssAnon:")? + kb("VmSwap:").unwrap_or(0)) / 1024)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_private_mb(_pid: u32) -> Option<u64> {
    None
}

/// RAM that can be handed to a program now, in MB (Windows' "available": free plus the cache it will give back).
#[cfg(windows)]
pub fn available_ram_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the struct is zeroed, its length field is set as the API requires, and the call only fills it in.
    unsafe {
        let mut s: MEMORYSTATUSEX = std::mem::zeroed();
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut s) != 0).then_some(s.ullAvailPhys / (1 << 20))
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn available_ram_mb() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    text.lines().find_map(|l| l.strip_prefix("MemAvailable:")).and_then(|r| r.trim().trim_end_matches("kB").trim().parse::<u64>().ok()).map(|kb| kb / 1024)
}

/// Memory a Mac can hand to a program now, from `vm_stat`: the free, inactive, speculative and purgeable pages, which
/// the system takes back on demand (Activity Monitor's "memory used" leaves the same pages out). Unified memory means
/// this one number is also what a model's weights can use on the GPU.
#[cfg(target_os = "macos")]
pub fn available_ram_mb() -> Option<u64> {
    parse_vm_stat(&command_text("vm_stat", &[])?)
}

#[cfg(any(target_os = "macos", test))]
fn parse_vm_stat(text: &str) -> Option<u64> {
    let page: u64 = text.lines().next()?.split("page size of").nth(1)?.split_whitespace().next()?.parse().ok()?;
    let pages = |label: &str| -> u64 {
        text.lines()
            .find_map(|l| l.strip_prefix(label))
            .and_then(|r| r.trim().trim_end_matches('.').parse().ok())
            .unwrap_or(0)
    };
    let total = pages("Pages free:") + pages("Pages inactive:") + pages("Pages speculative:") + pages("Pages purgeable:");
    (total > 0).then(|| total * page / (1 << 20))
}

#[cfg(target_os = "macos")]
fn system_ram_mb() -> u64 {
    command_text("sysctl", &["-n", "hw.memsize"]).and_then(|s| s.parse::<u64>().ok()).map_or(0, |b| b / (1 << 20))
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn system_ram_mb() -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else { return 0 };
    text.lines().find_map(|l| l.strip_prefix("MemTotal:")).and_then(|r| r.trim().trim_end_matches("kB").trim().parse::<u64>().ok()).map_or(0, |kb| kb / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_is_described() {
        let p = detect();
        assert!(matches!(p.os.as_str(), "windows" | "macos" | "linux"));
        assert!(p.ram_mb > 0, "system memory should be readable here");
        assert_eq!(p.unified, p.is_apple_silicon());
        assert_eq!(p, detect(), "the answer is read once");
    }

    #[test]
    fn vm_stat_output_becomes_available_megabytes() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               10000.
Pages active:                            200000.
Pages inactive:                           30000.
Pages speculative:                         2000.
Pages throttled:                              0.
Pages wired down:                         90000.
Pages purgeable:                           8000.
";
        // (10000 + 30000 + 2000 + 8000) pages of 16 KiB is 50000 * 16384 bytes, 781 MB.
        assert_eq!(parse_vm_stat(text), Some(781));
        assert_eq!(parse_vm_stat("not vm_stat output"), None);
        assert_eq!(parse_vm_stat("Mach Virtual Memory Statistics: (page size of 4096 bytes)
"), None);
    }

    #[test]
    fn available_memory_is_readable_and_within_the_total() {
        if cfg!(target_os = "macos") {
            return;
        }
        let free = available_ram_mb().expect("available memory should be readable here");
        assert!(free > 0 && free <= detect().ram_mb, "{free} MB available of {} MB", detect().ram_mb);
    }
}
