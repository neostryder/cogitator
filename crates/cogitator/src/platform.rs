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

fn command_text(program: &str, args: &[&str]) -> Option<String> {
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

#[cfg(target_os = "macos")]
pub fn available_ram_mb() -> Option<u64> {
    None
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
    fn available_memory_is_readable_and_within_the_total() {
        if cfg!(target_os = "macos") {
            return;
        }
        let free = available_ram_mb().expect("available memory should be readable here");
        assert!(free > 0 && free <= detect().ram_mb, "{free} MB available of {} MB", detect().ram_mb);
    }
}
