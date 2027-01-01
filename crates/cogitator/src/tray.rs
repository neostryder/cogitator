//! The tray icon: the fleet's state at a glance, for the person at the machine.
//!
//! The mark is the Patient Eye. The eye is shut while nothing is being served and open while a request is in flight, the ring
//! around it shows how much of the connected machine's memory budget is in use, and a dot appears only when something needs the
//! owner (amber) or has failed (red). The tooltip and the menu carry the same few lines. Left click opens the cabinet; the menu can
//! pause the GPU loads for a while or free the GPU now.
//!
//! The tray is its own program, `cogitator-tray`, which connects to a gateway the way any other client does (see `tray_link`) and
//! reads the same live stream the cabinet reads. What to show is worked out here, by `Inputs::from_doc` and `summarize`, which are
//! plain data in and out and run everywhere.

use serde_json::Value;
use std::time::{Duration, Instant};

use crate::icon::{Dot, Look};

/// Everything the tray needs from the running gateway, gathered in one pass.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub budget_mb: u64,
    pub used_mb: u64,
    /// Models with a request in flight right now.
    pub serving: Vec<String>,
    /// Models loaded right now, serving or idle.
    pub loaded: Vec<String>,
    /// Always-on services that are not running.
    pub down_services: Vec<String>,
    pub down_peers: Vec<String>,
    pub pending_installs: usize,
    /// Seconds left on a pause the owner set; absent when not paused.
    pub paused_secs: Option<u64>,
    /// Whether this machine has a load gate, which decides whether the pause items are offered.
    pub has_gate: bool,
    /// Memory leases held on the machine the tray is connected to.
    pub loans: Vec<Loan>,
    /// Models that were unloaded for leases and are not loaded again yet.
    pub restoring: Vec<String>,
    /// Models loaded again after a lease. [`Restored`] fills this in.
    pub restored: Vec<String>,
    /// Set when the tray cannot read the gateway: the one line that says why. Everything else is then unknown and is not shown.
    pub offline: Option<String>,
}

/// A memory lease in the form the menu displays.
#[derive(Debug, Clone, PartialEq)]
pub struct Loan {
    pub id: String,
    pub holder: String,
    pub mb: u64,
    pub expires_in_secs: u64,
    /// True when a game or a pause started during the lease.
    pub wanted_back: bool,
}

/// How long after a lease the menu keeps listing the models that loaded again.
const RESTORED_FOR: Duration = Duration::from_secs(600);

/// Tracks models across frames of the stream to notice when they load again after a lease, because no single frame
/// shows it.
#[derive(Debug, Default)]
pub struct Restored {
    waiting: Vec<String>,
    back: Vec<String>,
    since: Option<Instant>,
}

impl Restored {
    /// Takes the waiting and loaded models from one frame and returns those to report as loaded again.
    pub fn note(&mut self, restoring: &[String], loaded: &[String], now: Instant) -> Vec<String> {
        if self.since.is_some_and(|at| now.duration_since(at) >= RESTORED_FOR) {
            self.back.clear();
            self.since = None;
        }
        for model in restoring {
            self.back.retain(|name| name != model);
            if !self.waiting.contains(model) {
                self.waiting.push(model.clone());
            }
        }
        let returned: Vec<String> = self.waiting.iter().filter(|model| loaded.contains(model) && !restoring.contains(model)).cloned().collect();
        if !returned.is_empty() {
            self.waiting.retain(|model| !returned.contains(model));
            for model in returned {
                if !self.back.contains(&model) {
                    self.back.push(model);
                }
            }
            self.since = Some(now);
        }
        self.back.clone()
    }
}

impl Inputs {
    /// A tray that has no connection to show: one line saying why, a shut eye and a red dot.
    pub fn offline(why: impl Into<String>) -> Self {
        Inputs { offline: Some(why.into()), ..Inputs::default() }
    }

    /// Reads one frame of `/api/v1/stream` (and, when it is known, the gate's answer from `/api/v1/gate`). The connected machine
    /// drives the ring and the pause items; a peer adds to what is being served and is named when it stops answering.
    pub fn from_doc(doc: &Value, gate: Option<&Value>) -> Inputs {
        let ledger = &doc["hosts"]["self"]["ledger"];
        let models = |ledger: &Value, keep: &dyn Fn(&str) -> bool| -> Vec<String> {
            ledger["models"]
                .as_array()
                .map(|all| all.iter().filter(|m| m["state"].as_str().is_some_and(keep)).filter_map(|m| m["id"].as_str().map(String::from)).collect())
                .unwrap_or_default()
        };
        let mut serving = models(ledger, &|s| s == "busy");
        let loaded = models(ledger, &|s| s == "busy" || s == "ready");
        let down_services = ledger["models"]
            .as_array()
            .map(|all| all.iter().filter(|m| m["resident"] == true && m["state"] == "installed").filter_map(|m| m["id"].as_str().map(String::from)).collect())
            .unwrap_or_default();
        let mut down_peers = Vec::new();
        for peer in doc["hosts"]["peers"].as_array().into_iter().flatten() {
            let name = peer["name"].as_str().unwrap_or("a peer");
            if peer["up"] == false {
                down_peers.push(name.to_string());
            } else {
                serving.extend(models(&peer["ledger"], &|s| s == "busy").into_iter().map(|m| format!("{m} on {name}")));
            }
        }
        let pending_installs = doc["installs"]["requests"].as_array().map_or(0, |all| all.iter().filter(|r| r["status"] == "pending").count());
        let gate = gate.filter(|g| g["enabled"] == true);
        Inputs {
            budget_mb: ledger["budget_mb"].as_u64().unwrap_or(0),
            used_mb: ledger["used_mb"].as_u64().unwrap_or(0),
            serving,
            loaded,
            down_services,
            down_peers,
            pending_installs,
            paused_secs: gate.and_then(|g| g["paused_secs"].as_u64()),
            loans: ledger["leases"]
                .as_array()
                .map(|all| {
                    all.iter()
                        .filter_map(|l| {
                            Some(Loan {
                                id: l["id"].as_str()?.to_string(),
                                holder: l["holder"].as_str()?.to_string(),
                                mb: l["vram_mb"].as_u64().filter(|mb| *mb > 0).or_else(|| l["ram_mb"].as_u64()).unwrap_or(0),
                                expires_in_secs: l["expires_in_secs"].as_u64().unwrap_or(0),
                                wanted_back: l["wanted_back"].is_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            restoring: ledger["restoring"].as_array().map(|all| all.iter().filter_map(|m| m.as_str().map(String::from)).collect()).unwrap_or_default(),
            restored: Vec::new(),
            has_gate: gate.is_some(),
            offline: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub look: Look,
    pub tooltip: String,
    /// The lines the menu shows above its actions, most important first.
    pub lines: Vec<String>,
}

fn gb(mb: u64) -> String {
    format!("{:.1} GB", mb as f64 / 1000.0)
}

fn names(list: &[String]) -> String {
    match list {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Windows cuts a tooltip at 127 characters.
const TOOLTIP_MAX: usize = 127;

pub fn summarize(i: &Inputs) -> Summary {
    if let Some(why) = &i.offline {
        let tooltip = format!("Cogitator: {why}");
        let tooltip = if tooltip.chars().count() > TOOLTIP_MAX { tooltip.chars().take(TOOLTIP_MAX - 3).collect::<String>() + "..." } else { tooltip };
        return Summary { look: Look::tray(false, 0.0, Dot::Red), tooltip, lines: vec![why.clone()] };
    }
    let mut lines = Vec::new();
    lines.push(if !i.serving.is_empty() {
        format!("Serving {}", names(&i.serving))
    } else if !i.loaded.is_empty() {
        format!("Idle, {} loaded", names(&i.loaded))
    } else {
        "Idle, nothing loaded".to_string()
    });
    if i.budget_mb > 0 {
        lines.push(format!("Memory {} of {} in use", gb(i.used_mb), gb(i.budget_mb)));
    }
    for loan in &i.loans {
        let (holder, mb, left) = (&loan.holder, loan.mb, loan.expires_in_secs.div_ceil(60));
        lines.push(if loan.wanted_back {
            format!("{holder} was asked to give back {mb} MB")
        } else {
            format!("{holder} is borrowing {mb} MB, {left} min left")
        });
    }
    if !i.restoring.is_empty() {
        let names = i.restoring.join(", ");
        lines.push(format!("Waiting to load again: {names}"));
    }
    if !i.restored.is_empty() {
        let names = i.restored.join(", ");
        lines.push(format!("Loaded again: {names}"));
    }
    if i.pending_installs > 0 {
        lines.push(format!("{} for your approval", plural(i.pending_installs, "install waits", "installs wait")));
    }
    for peer in &i.down_peers {
        lines.push(format!("{peer} is not answering"));
    }
    for service in &i.down_services {
        lines.push(format!("{service} is not running"));
    }
    if let Some(left) = i.paused_secs {
        lines.push(format!("GPU loads paused, {} min left", left.div_ceil(60)));
    }

    let dot = if !i.down_peers.is_empty() || !i.down_services.is_empty() {
        Dot::Red
    } else if i.pending_installs > 0 || i.loans.iter().any(|loan| loan.wanted_back) {
        Dot::Amber
    } else {
        Dot::None
    };
    // The ring moves in twentieths so a model loading does not repaint the icon every second.
    let ledger = if i.budget_mb == 0 { 0.0 } else { ((i.used_mb as f32 / i.budget_mb as f32).clamp(0.0, 1.0) * 20.0).round() / 20.0 };
    let mut tooltip = format!("Cogitator: {}", lines.join(". "));
    if tooltip.chars().count() > TOOLTIP_MAX {
        tooltip = tooltip.chars().take(TOOLTIP_MAX - 3).collect::<String>() + "...";
    }
    Summary { look: Look::tray(!i.serving.is_empty(), ledger, dot), tooltip, lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> Inputs {
        Inputs { budget_mb: 11000, used_mb: 7000, serving: vec!["gemma-12b".into()], loaded: vec!["gemma-12b".into(), "nomic-embed".into()], has_gate: true, ..Inputs::default() }
    }

    #[test]
    fn serving_opens_the_eye_and_names_what_is_served() {
        let s = summarize(&busy());
        assert!(s.look.open && s.look.dot == Dot::None);
        assert_eq!(s.lines[0], "Serving gemma-12b");
        assert_eq!(s.lines[1], "Memory 7.0 GB of 11.0 GB in use");
        assert!(s.tooltip.starts_with("Cogitator: Serving gemma-12b. Memory 7.0 GB"));
    }

    #[test]
    fn an_idle_cabinet_keeps_its_eye_shut() {
        let s = summarize(&Inputs { serving: Vec::new(), ..busy() });
        assert!(!s.look.open);
        assert_eq!(s.lines[0], "Idle, gemma-12b and nomic-embed loaded");
        let empty = summarize(&Inputs { budget_mb: 11000, ..Inputs::default() });
        assert_eq!(empty.lines[0], "Idle, nothing loaded");
        assert_eq!(empty.look.ledger, 0.0);
    }

    #[test]
    fn the_dot_is_amber_when_something_waits_and_red_when_something_failed() {
        let waiting = summarize(&Inputs { pending_installs: 2, ..busy() });
        assert_eq!(waiting.look.dot, Dot::Amber);
        assert!(waiting.lines.contains(&"2 installs wait for your approval".to_string()));
        let one = summarize(&Inputs { pending_installs: 1, ..busy() });
        assert!(one.lines.contains(&"1 install waits for your approval".to_string()));
        let down = summarize(&Inputs { pending_installs: 2, down_peers: vec!["bravo".into()], ..busy() });
        assert_eq!(down.look.dot, Dot::Red, "a failure outranks a request");
        assert!(down.lines.contains(&"bravo is not answering".to_string()));
        let service = summarize(&Inputs { down_services: vec!["laya-lora".into()], ..busy() });
        assert_eq!(service.look.dot, Dot::Red);
    }

    #[test]
    fn a_pause_is_said_but_is_not_an_alarm() {
        let s = summarize(&Inputs { paused_secs: Some(3100), ..busy() });
        assert_eq!(s.look.dot, Dot::None);
        assert_eq!(s.lines.last().unwrap(), "GPU loads paused, 52 min left");
    }

    #[test]
    fn the_ring_moves_in_twentieths_and_never_leaves_the_circle() {
        let at = |used| summarize(&Inputs { budget_mb: 1000, used_mb: used, ..Inputs::default() }).look.ledger;
        assert_eq!(at(500), 0.5);
        assert_eq!(at(503), 0.5, "a few MB does not repaint the icon");
        assert_eq!(at(5000), 1.0);
    }

    #[test]
    fn a_long_summary_still_fits_the_tooltip() {
        let many = Inputs { down_peers: (0..12).map(|n| format!("machine-number-{n}")).collect(), ..busy() };
        let s = summarize(&many);
        assert!(s.tooltip.chars().count() <= TOOLTIP_MAX && s.tooltip.ends_with("..."));
        assert!(s.lines.len() > 12, "the menu still lists every line");
    }

    fn frame() -> Value {
        serde_json::json!({
            "hosts": {
                "self": {"ledger": {"budget_mb": 11000, "used_mb": 7600, "models": [
                    {"id": "gemma-12b", "state": "busy", "resident": false},
                    {"id": "nomic-embed", "state": "ready", "resident": false},
                    {"id": "laya-lora", "state": "installed", "resident": true},
                    {"id": "other", "state": "installed", "resident": false}
                ]}},
                "peers": [
                    {"name": "bravo", "up": true, "ledger": {"models": [{"id": "qwen-9b", "state": "busy"}]}},
                    {"name": "charlie", "up": false, "ledger": null}
                ]
            },
            "installs": {"requests": [{"status": "pending"}, {"status": "done"}, {"status": "pending"}]},
        })
    }

    #[test]
    fn a_stream_frame_becomes_fleet_wide_inputs() {
        let i = Inputs::from_doc(&frame(), Some(&serde_json::json!({"enabled": true, "paused_secs": 1800})));
        assert_eq!((i.budget_mb, i.used_mb), (11000, 7600));
        assert_eq!(i.serving, vec!["gemma-12b".to_string(), "qwen-9b on bravo".to_string()]);
        assert_eq!(i.loaded, vec!["gemma-12b".to_string(), "nomic-embed".to_string()]);
        assert_eq!(i.down_services, vec!["laya-lora".to_string()], "only an always-on service that is not running counts");
        assert_eq!(i.down_peers, vec!["charlie".to_string()]);
        assert_eq!(i.pending_installs, 2);
        assert_eq!((i.has_gate, i.paused_secs), (true, Some(1800)));
        let s = summarize(&i);
        assert_eq!(s.look.dot, Dot::Red);
        assert!(s.look.open);
    }

    #[test]
    fn a_machine_without_a_gate_offers_no_pause() {
        let none = Inputs::from_doc(&frame(), Some(&serde_json::json!({"enabled": false})));
        assert!(!none.has_gate && none.paused_secs.is_none());
        assert!(!Inputs::from_doc(&frame(), None).has_gate, "before the gate has answered, no pause is offered");
        let empty = Inputs::from_doc(&serde_json::json!({}), None);
        assert_eq!((empty.budget_mb, empty.serving.len(), empty.pending_installs), (0, 0, 0));
    }

    #[test]
    fn an_offline_tray_says_why_and_shows_a_red_dot_on_a_shut_eye() {
        let s = summarize(&Inputs::offline("Cloudflare Access turned down the service token"));
        assert_eq!(s.lines, vec!["Cloudflare Access turned down the service token".to_string()]);
        assert!(!s.look.open && s.look.dot == Dot::Red && s.look.ledger == 0.0);
        assert_eq!(s.tooltip, "Cogitator: Cloudflare Access turned down the service token");
    }

    #[test]
    fn many_models_are_summarized_by_count() {
        let loaded: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(names(&loaded), "a, b and 2 more");
    }

    #[test]
    fn a_lease_is_named_with_its_time_left() {
        use serde_json::json;

        let ledger = json!({"budget_mb": 11000, "used_mb": 0, "models": [], "restoring": ["gemma-12b"],
            "leases": [{"id": "a1", "holder": "Renderer", "vram_mb": 4000, "ram_mb": 0, "expires_in_secs": 61},
                       {"id": "b2", "holder": "Trainer", "vram_mb": 0, "ram_mb": 2000, "expires_in_secs": 600, "wanted_back": "a game is running"}]});
        let inputs = Inputs::from_doc(&json!({"hosts": {"self": {"ledger": ledger}}}), None);
        let s = summarize(&inputs);
        assert_eq!(inputs.loans.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["a1", "b2"]);
        assert!(s.lines.contains(&"Renderer is borrowing 4000 MB, 2 min left".to_string()), "{:?}", s.lines);
        assert!(s.lines.contains(&"Trainer was asked to give back 2000 MB".to_string()), "{:?}", s.lines);
        assert!(s.lines.contains(&"Waiting to load again: gemma-12b".to_string()), "{:?}", s.lines);
        assert!(s.look.dot == Dot::Amber && s.tooltip.chars().count() <= 127);
    }

    #[test]
    fn a_model_that_loads_again_after_a_lease_is_reported_for_a_while() {
        let mut restored = Restored::default();
        let start = Instant::now();
        let big = ["big".to_string()];
        assert!(restored.note(&big, &[], start).is_empty());
        assert_eq!(restored.note(&[], &big, start), big);
        assert_eq!(restored.note(&[], &big, start + Duration::from_secs(60)), big);
        assert!(restored.note(&[], &big, start + RESTORED_FOR).is_empty());
    }
}
