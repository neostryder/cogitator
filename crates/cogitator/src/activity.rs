//! Who is using this machine: a short memory of recent requests by the key that made them, and which of them woke a model.
//!
//! It answers "why is that engine loaded?" and "what keeps asking?". The record lives in memory, so a restart starts it empty;
//! it keeps the last few thousand requests, which is days of ordinary traffic and minutes of a bulk job.

use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// How many requests are remembered.
const KEEP: usize = 5000;
/// The width of the sparklines: one bucket per minute for an hour.
const BUCKETS: usize = 60;
const MINUTE_MS: u64 = 60_000;
const RECENT: usize = 40;
const WAKES: usize = 15;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Event {
    /// When the request arrived, in milliseconds since the Unix epoch.
    pub at_ms: u64,
    pub caller: String,
    /// Sent by a low-class key or marked low by the sender.
    pub low: bool,
    /// What was asked for: the path after /v1/, such as `chat/completions`.
    pub kind: String,
    /// The model or role name in the request.
    pub asked: String,
    /// The machine and model that answered; absent when nothing did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub status: u16,
    /// The gateway's own reason when it refused, such as `gate_closed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Milliseconds until the answer began, which includes any load.
    pub ms: u64,
    /// This request started the engine that answered it.
    pub woke: bool,
    /// A later link of the role chain answered.
    pub degraded: bool,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[derive(Default)]
pub struct Activity {
    events: Mutex<VecDeque<Event>>,
}

impl Activity {
    pub fn record(&self, event: Event) {
        let mut events = self.events.lock().unwrap();
        if events.len() == KEEP {
            events.pop_front();
        }
        events.push_back(event);
    }

    /// The document the cabinet and `/api/v1/activity` show, as of `now`.
    pub fn view(&self, now: u64) -> serde_json::Value {
        let events = self.events.lock().unwrap();
        let end = now / MINUTE_MS;
        let first = end.saturating_sub(BUCKETS as u64 - 1);
        let bucket = |at: u64| -> Option<usize> {
            let m = at / MINUTE_MS;
            (m >= first && m <= end).then(|| (m - first) as usize)
        };

        struct Tally {
            total: u64,
            hour: u64,
            low: u64,
            errors: u64,
            woke: u64,
            last_ms: u64,
            spark: [u32; BUCKETS],
        }
        let mut by: HashMap<&str, Tally> = HashMap::new();
        let mut all = [0u32; BUCKETS];
        for e in events.iter() {
            let t = by.entry(e.caller.as_str()).or_insert(Tally { total: 0, hour: 0, low: 0, errors: 0, woke: 0, last_ms: 0, spark: [0; BUCKETS] });
            t.total += 1;
            t.low += u64::from(e.low);
            t.errors += u64::from(e.status >= 400);
            t.woke += u64::from(e.woke);
            t.last_ms = t.last_ms.max(e.at_ms);
            if let Some(i) = bucket(e.at_ms) {
                t.hour += 1;
                t.spark[i] += 1;
                all[i] += 1;
            }
        }
        let mut callers: Vec<(&str, Tally)> = by.into_iter().collect();
        callers.sort_by(|a, b| b.1.hour.cmp(&a.1.hour).then(b.1.total.cmp(&a.1.total)).then(a.0.cmp(b.0)));
        let callers: Vec<serde_json::Value> = callers
            .into_iter()
            .map(|(name, t)| {
                serde_json::json!({"name": name, "total": t.total, "hour": t.hour, "low": t.low, "errors": t.errors, "woke": t.woke, "last_ms": t.last_ms, "spark": t.spark.as_slice()})
            })
            .collect();
        let recent: Vec<&Event> = events.iter().rev().take(RECENT).collect();
        let wakes: Vec<&Event> = events.iter().rev().filter(|e| e.woke).take(WAKES).collect();
        serde_json::json!({
            "server_now_ms": now,
            "minute_end": end * MINUTE_MS,
            "total": events.len(),
            "since_ms": events.front().map(|e| e.at_ms),
            "spark": all.as_slice(),
            "callers": callers,
            "recent": recent,
            "wakes": wakes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(at_ms: u64, caller: &str, status: u16, woke: bool) -> Event {
        Event { at_ms, caller: caller.into(), low: false, kind: "chat/completions".into(), asked: "gemma".into(), host: Some("eru".into()), model: Some("gemma-12b".into()), status, error: None, ms: 40, woke, degraded: false }
    }

    #[test]
    fn requests_are_counted_by_caller_and_placed_in_the_minute_they_arrived() {
        let a = Activity::default();
        let now = 10 * 60 * MINUTE_MS + 5_000;
        a.record(event(now - 1_000, "augur", 200, false));
        a.record(event(now - 2 * MINUTE_MS, "augur", 200, true));
        a.record(event(now - 90 * MINUTE_MS, "augur", 200, false));
        a.record(event(now - 500, "scout", 503, false));
        let v = a.view(now);
        let callers = v["callers"].as_array().unwrap();
        assert_eq!(callers[0]["name"], "augur");
        assert_eq!(callers[0]["total"], 3);
        assert_eq!(callers[0]["hour"], 2, "the request from 90 minutes ago is outside the hour");
        assert_eq!(callers[0]["woke"], 1);
        assert_eq!(callers[1]["name"], "scout");
        assert_eq!(callers[1]["errors"], 1);
        let spark = callers[0]["spark"].as_array().unwrap();
        assert_eq!(spark.len(), BUCKETS);
        assert_eq!(spark[BUCKETS - 1], 1);
        assert_eq!(spark[BUCKETS - 3], 1);
        assert_eq!(v["wakes"].as_array().unwrap().len(), 1);
        assert_eq!(v["recent"][0]["caller"], "scout", "newest first");
    }

    #[test]
    fn the_oldest_requests_fall_off_when_the_memory_is_full() {
        let a = Activity::default();
        for i in 0..(KEEP as u64 + 10) {
            a.record(event(i, "x", 200, false));
        }
        let v = a.view(KEEP as u64);
        assert_eq!(v["total"], KEEP);
        assert_eq!(v["since_ms"], 10);
    }
}
