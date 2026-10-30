//! Remembers when each model last served a request, so a model that has sat unused for weeks can be told apart from one
//! that was only idle this morning. The times survive a restart; the memory ledger's own clock does not.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Stored {
    /// When tracking began on this machine, in seconds since the Unix epoch. A model that has never served anything
    /// cannot be called idle for longer than this.
    since: u64,
    /// Engine id to the last time it took a request, in seconds since the Unix epoch.
    served: BTreeMap<String, u64>,
}

struct State {
    stored: Stored,
    dirty: bool,
    flushed: Instant,
}

pub struct UsageLog {
    path: PathBuf,
    state: Mutex<State>,
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl UsageLog {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("models").join("last-served.json")
    }

    /// Reads the log, or starts one now when there is none (or it cannot be read).
    pub fn open(data_dir: &Path) -> Self {
        let path = Self::path(data_dir);
        let (stored, fresh) = match std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Stored>(&b).ok()) {
            Some(s) => (s, false),
            None => (Stored { since: now_secs(), served: BTreeMap::new() }, true),
        };
        let log = UsageLog { path, state: Mutex::new(State { stored, dirty: fresh, flushed: Instant::now() }) };
        log.flush();
        log
    }

    pub fn touch(&self, id: &str) {
        self.touch_at(id, now_secs());
    }

    pub fn touch_at(&self, id: &str, secs: u64) {
        let mut s = self.state.lock().unwrap();
        if s.stored.served.get(id) != Some(&secs) {
            s.stored.served.insert(id.to_string(), secs);
            s.dirty = true;
        }
    }

    pub fn last_served(&self, id: &str) -> Option<u64> {
        self.state.lock().unwrap().stored.served.get(id).copied()
    }

    pub fn since(&self) -> u64 {
        self.state.lock().unwrap().stored.since
    }

    /// Writes the log when something changed and `every` has passed since the last write.
    pub fn flush_if_due(&self, every: Duration) {
        let due = {
            let s = self.state.lock().unwrap();
            s.dirty && s.flushed.elapsed() >= every
        };
        if due {
            self.flush();
        }
    }

    pub fn flush(&self) {
        let mut s = self.state.lock().unwrap();
        if !s.dirty {
            return;
        }
        let Ok(bytes) = serde_json::to_vec_pretty(&s.stored) else { return };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, &self.path).is_ok() {
            s.dirty = false;
            s.flushed = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cogitator-usage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_served_time_survives_a_restart() {
        let dir = scratch("restart");
        let log = UsageLog::open(&dir);
        log.touch_at("gemma", 1_000_000);
        log.flush();
        let again = UsageLog::open(&dir);
        assert_eq!(again.last_served("gemma"), Some(1_000_000));
        assert_eq!(again.last_served("never"), None);
        assert_eq!(again.since(), log.since());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_log_notes_when_tracking_began_and_a_write_waits_until_due() {
        let dir = scratch("due");
        let log = UsageLog::open(&dir);
        assert!(UsageLog::path(&dir).exists(), "the start of tracking is written at once");
        log.touch_at("a", 5);
        log.flush_if_due(Duration::from_secs(3600));
        assert!(UsageLog::open(&dir).last_served("a").is_none(), "not yet due, so nothing written");
        log.flush_if_due(Duration::ZERO);
        assert_eq!(UsageLog::open(&dir).last_served("a"), Some(5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_log_starts_over_instead_of_failing() {
        let dir = scratch("bad");
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(UsageLog::path(&dir), b"not json").unwrap();
        let log = UsageLog::open(&dir);
        assert_eq!(log.last_served("x"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
