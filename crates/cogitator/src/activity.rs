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
const RECENT: usize = 100;
const FAILURE_GROUPS: usize = 12;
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
    /// The caller's class: `interactive`, `normal` or `low`.
    pub class: String,
    /// The request came through Augur: its caller name, its user agent or an `x-cogitator-source` header says so.
    pub via_augur: bool,
    /// What the request was for, in plain words: `chat`, `embedding`, `transcription`, `image`, and so on. A sender
    /// can say it itself with an `x-cogitator-activity` header; otherwise it is read from the path.
    pub activity: String,
    /// The program that sent it, from `x-cogitator-source` or the user agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The machine that forwarded this request here, when another Cogitator did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forwarded_by: Option<String>,
    /// Which link of the role chain answered, and how many there were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<u8>,
    /// Members of the chain that were passed over or failed before the answer, with the reason for each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
    /// What went wrong, in the engine's own words when it said anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Size of the request body in bytes.
    pub bytes: u64,
    /// The client asked for a streamed answer.
    pub stream: bool,
    /// The request asked for structured output (`response_format`).
    pub structured: bool,
    /// `ok`, `degraded` (a later link answered), `refused` (the gateway turned it away: gate, class, preemption) or `failed`.
    pub outcome: String,
}

/// The outcome word for an answer: what a person scanning the log wants to know first.
pub fn outcome_of(status: u16, error: Option<&str>, degraded: bool) -> &'static str {
    if status < 400 {
        if degraded { "degraded" } else { "ok" }
    } else if matches!(error, Some("gate_closed" | "deferred" | "no_capacity" | "yielding" | "preempted" | "busy")) || status == 429 {
        "refused"
    } else {
        "failed"
    }
}

/// The `pct`th percentile of `ms` by nearest rank, or `None` when there are no samples.
fn percentile(ms: &mut [u64], pct: usize) -> Option<u64> {
    if ms.is_empty() {
        return None;
    }
    ms.sort_unstable();
    Some(ms[(ms.len() * pct).div_ceil(100).saturating_sub(1).min(ms.len() - 1)])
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
        // What keeps failing: failures grouped by what went wrong, so thousands of identical lines read as one row.
        struct Group<'a> {
            count: u64,
            first_ms: u64,
            last_ms: u64,
            callers: Vec<&'a str>,
            sample: &'a Event,
        }
        let mut groups: HashMap<String, Group> = HashMap::new();
        for e in events.iter().filter(|e| e.outcome == "failed") {
            let why = e.error.as_deref().or(e.detail.as_deref()).or(e.tried.first().map(String::as_str)).unwrap_or("no reason recorded");
            let key = format!("{} {} {}", e.status, e.asked, why);
            let g = groups.entry(key).or_insert(Group { count: 0, first_ms: e.at_ms, last_ms: e.at_ms, callers: Vec::new(), sample: e });
            g.count += 1;
            g.first_ms = g.first_ms.min(e.at_ms);
            if e.at_ms >= g.last_ms {
                g.last_ms = e.at_ms;
                g.sample = e;
            }
            if !g.callers.contains(&e.caller.as_str()) && g.callers.len() < 6 {
                g.callers.push(e.caller.as_str());
            }
        }
        let mut groups: Vec<Group> = groups.into_values().collect();
        groups.sort_by(|a, b| b.count.cmp(&a.count).then(b.last_ms.cmp(&a.last_ms)));
        let failures: Vec<serde_json::Value> = groups
            .into_iter()
            .take(FAILURE_GROUPS)
            .map(|g| serde_json::json!({"count": g.count, "first_ms": g.first_ms, "last_ms": g.last_ms, "callers": g.callers, "sample": g.sample}))
            .collect();
        // Which models carry the work: each answering model's share of the record and how long its answers take. Wake-ups
        // include the load, so they are timed apart from the answers that found the engine already running.
        struct Load {
            total: u64,
            errors: u64,
            woke: u64,
            last_ms: u64,
            answered: Vec<u64>,
            wakes: Vec<u64>,
        }
        let mut loads: HashMap<&str, Load> = HashMap::new();
        for e in events.iter() {
            let Some(model) = e.model.as_deref() else { continue };
            let l = loads.entry(model).or_insert(Load { total: 0, errors: 0, woke: 0, last_ms: 0, answered: Vec::new(), wakes: Vec::new() });
            l.total += 1;
            l.errors += u64::from(e.status >= 400);
            l.woke += u64::from(e.woke);
            l.last_ms = l.last_ms.max(e.at_ms);
            if e.status < 400 {
                if e.woke { l.wakes.push(e.ms) } else { l.answered.push(e.ms) }
            }
        }
        let served: u64 = loads.values().map(|l| l.total).sum();
        let mut loads: Vec<(&str, Load)> = loads.into_iter().collect();
        loads.sort_by(|a, b| b.1.total.cmp(&a.1.total).then(a.0.cmp(b.0)));
        let models: Vec<serde_json::Value> = loads
            .into_iter()
            .map(|(name, mut l)| {
                let share = (l.total * 100 + served / 2).checked_div(served).unwrap_or(0);
                serde_json::json!({"name": name, "total": l.total, "share_pct": share, "errors": l.errors, "woke": l.woke, "last_ms": l.last_ms,
                    "p50_ms": percentile(&mut l.answered, 50), "p95_ms": percentile(&mut l.answered, 95), "wake_ms": percentile(&mut l.wakes, 50)})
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
            "models": models,
            "failures": failures,
            "recent": recent,
            "wakes": wakes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(at_ms: u64, caller: &str, status: u16, woke: bool) -> Event {
        Event { at_ms, caller: caller.into(), low: false, kind: "chat/completions".into(), asked: "gemma".into(), host: Some("alpha".into()), model: Some("gemma-12b".into()), status, error: None, ms: 40, woke, degraded: false, class: "normal".into(), via_augur: false, activity: "chat".into(), source: None, forwarded_by: None, position: None, of: None, tried: Vec::new(), detail: None, bytes: 0, stream: false, structured: false, outcome: "ok".into() }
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
    fn each_model_gets_its_share_of_the_work_and_its_own_latency() {
        let a = Activity::default();
        let now = 10 * 60 * MINUTE_MS;
        let ev = |model: &str, ms: u64, status: u16, woke: bool| {
            let mut e = event(now - 1_000, "augur", status, woke);
            e.model = Some(model.into());
            e.ms = ms;
            a.record(e);
        };
        for ms in [10, 20, 30, 40, 100] {
            ev("gemma-12b", ms, 200, false);
        }
        ev("gemma-12b", 4_000, 200, true);
        ev("gemma-12b", 5, 503, false);
        ev("qwen-8b", 50, 200, false);
        a.record({
            let mut e = event(now - 500, "augur", 404, false);
            e.model = None;
            e
        });
        let v = a.view(now);
        let m = v["models"].as_array().unwrap();
        assert_eq!(m.len(), 2, "a request nothing answered belongs to no model");
        assert_eq!((m[0]["name"].as_str(), m[0]["total"].as_u64(), m[0]["share_pct"].as_u64()), (Some("gemma-12b"), Some(7), Some(88)));
        assert_eq!((m[0]["p50_ms"].as_u64(), m[0]["p95_ms"].as_u64(), m[0]["wake_ms"].as_u64()), (Some(30), Some(100), Some(4_000)), "answers are timed apart from the wake-up");
        assert_eq!((m[0]["errors"].as_u64(), m[0]["woke"].as_u64()), (Some(1), Some(1)));
        assert_eq!((m[1]["name"].as_str(), m[1]["share_pct"].as_u64(), m[1]["wake_ms"].is_null()), (Some("qwen-8b"), Some(13), true));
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
