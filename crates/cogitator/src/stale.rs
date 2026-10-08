//! Remembers which engine processes the service started, so a service that died without cleaning up
//! (a kill, a crash, a power cut) does not leave an engine holding its port and its memory.
//!
//! On Windows a job object already kills the engines with the service; there this only keeps the files tidy.
//! On macOS and Linux the next start reads `run/<id>.pid` and ends any process still running that command.

use std::path::{Path, PathBuf};

fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("run")
}

/// Notes that engine `id` runs as `pid`, started from `command`.
pub fn record(data_dir: &Path, id: &str, pid: u32, command: &str) {
    let dir = dir(data_dir);
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(format!("{id}.pid")), format!("{pid}\n{command}\n"));
    }
}

pub fn forget(data_dir: &Path, id: &str) {
    let _ = std::fs::remove_file(dir(data_dir).join(format!("{id}.pid")));
}

/// Ends engines left over from a previous run and clears the notes. Returns the ids it had to end.
pub fn reap(data_dir: &Path) -> Vec<String> {
    let mut ended = Vec::new();
    let Ok(read) = std::fs::read_dir(dir(data_dir)) else {
        return ended;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("pid") {
            continue;
        }
        let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
        if let Ok(text) = std::fs::read_to_string(&path) {
            let mut lines = text.lines();
            if let (Some(pid), Some(command)) = (lines.next().and_then(|p| p.parse::<u32>().ok()), lines.next())
                && still_running(pid, command)
            {
                end(pid);
                ended.push(id);
            }
        }
        let _ = std::fs::remove_file(&path);
    }
    ended
}

/// True when `pid` is alive and its command line names the file the engine was started from, so a recycled pid
/// belonging to some other program is never touched.
#[cfg(unix)]
fn still_running(pid: u32, command: &str) -> bool {
    let name = Path::new(command).file_name().and_then(|n| n.to_str()).unwrap_or(command);
    match std::process::Command::new("ps").args(["-o", "command=", "-p", &pid.to_string()]).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).contains(name),
        _ => false,
    }
}

#[cfg(unix)]
fn end(pid: u32) {
    let kill = |signal: &str| {
        let _ = std::process::Command::new("kill").args([signal, &pid.to_string()]).status();
    };
    kill("-TERM");
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !still_alive(pid) {
            return;
        }
    }
    kill("-KILL");
}

#[cfg(unix)]
fn still_alive(pid: u32) -> bool {
    std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(not(unix))]
fn still_running(_pid: u32, _command: &str) -> bool {
    false
}

#[cfg(not(unix))]
fn end(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_written_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "m1", 4242, "/x/llama-server");
        assert_eq!(std::fs::read_to_string(dir.path().join("run/m1.pid")).unwrap(), "4242\n/x/llama-server\n");
        forget(dir.path(), "m1");
        assert!(!dir.path().join("run/m1.pid").exists());
    }

    #[test]
    fn a_dead_or_unrelated_process_is_left_alone_and_the_note_cleared() {
        let dir = tempfile::tempdir().unwrap();
        // Pid 1 is alive on unix but is never running this command; a huge pid is not alive at all.
        record(dir.path(), "a", 1, "/nowhere/engine-that-does-not-exist");
        record(dir.path(), "b", 4_000_000, "/nowhere/engine-that-does-not-exist");
        assert!(reap(dir.path()).is_empty());
        assert!(!dir.path().join("run/a.pid").exists());
        assert!(!dir.path().join("run/b.pid").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_engine_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        // `sleep 300` stands in for an engine the previous service left behind.
        let mut child = std::process::Command::new("sleep").arg("300").spawn().unwrap();
        record(dir.path(), "left", child.id(), "/bin/sleep");
        assert_eq!(reap(dir.path()), vec!["left".to_string()]);
        assert!(child.wait().is_ok());
    }
}
