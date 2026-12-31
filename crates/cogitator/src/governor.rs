//! The resource governor answer: a caller doing accelerated work in bounded units asks, between units, whether to go on.
//!
//! The answer is the load gate's own state put in the four words a batch worker needs. The gate stays the authority for
//! Cogitator's engines; this only reports what it would do, so a caller that asks and obeys never competes with it.

use crate::gate::{Gate, Sample};
use serde::Serialize;
use serde_json::{Value, json};

/// The kinds of accelerated work a caller may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkClass {
    Embed,
    Derive,
    VectorIndex,
}

impl WorkClass {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "embed" => Some(Self::Embed),
            "derive" => Some(Self::Derive),
            "vector-index" => Some(Self::VectorIndex),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Embed => "embed",
            Self::Derive => "derive",
            Self::VectorIndex => "vector-index",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    /// Carry on at full pace.
    Proceed,
    /// Carry on with less: one worker and smaller batches, so the machine keeps room for the person using it.
    Reduce,
    /// Do not start the next unit yet; ask again after `retry_after_secs`.
    Defer,
    /// Stop at this checkpoint and keep the job resumable; ask again after `retry_after_secs`.
    Stop,
}

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub answer: Answer,
    pub class: &'static str,
    /// Why, in plain words; empty for a plain proceed.
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    /// With `reduce`: how many units to run at once and what fraction of the usual batch to take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_scale: Option<f32>,
    pub sample: Sample,
}

/// Free system memory under which a batch worker is asked to take smaller steps, in MB.
const RAM_TIGHT_MB: u64 = 2048;
/// How long a game or an owner's pause is treated as lasting before the caller asks again.
const HOLD_RETRY_SECS: u64 = 60;
const MIN_RETRY_SECS: u64 = 5;

/// What the gate would have a caller of `class` do right now. `interactive` marks work a person is waiting on (a search
/// query being embedded), which the person's own presence never holds back.
pub fn judge(gate: &Gate, class: WorkClass, interactive: bool) -> Verdict {
    let sample = gate.sample();
    let cfg = gate.config();
    let mut verdict = Verdict { answer: Answer::Proceed, class: class.name(), reasons: Vec::new(), retry_after_secs: None, max_concurrency: None, batch_scale: None, sample: sample.clone() };
    if let Some(left) = gate.paused_for() {
        verdict.answer = Answer::Stop;
        verdict.reasons.push(format!("paused by the owner for {} more min", left.as_secs().div_ceil(60)));
        verdict.retry_after_secs = Some(left.as_secs().clamp(MIN_RETRY_SECS, HOLD_RETRY_SECS));
        return verdict;
    }
    if let Some(game) = sample.games.first() {
        verdict.answer = Answer::Stop;
        verdict.reasons.push(format!("{game} is running"));
        verdict.retry_after_secs = Some(HOLD_RETRY_SECS);
        return verdict;
    }
    if !interactive && sample.idle_secs < cfg.idle_secs {
        verdict.answer = Answer::Defer;
        verdict.reasons.push(format!("the keyboard or mouse was used {} s ago; background work waits for {} s of quiet", sample.idle_secs, cfg.idle_secs));
        verdict.retry_after_secs = Some((cfg.idle_secs - sample.idle_secs).max(MIN_RETRY_SECS));
        return verdict;
    }
    if let Some(free) = sample.vram_free_mb
        && free < cfg.headroom_mb(sample.vram_total_mb)
    {
        verdict.reasons.push(format!("only {free} MB of video memory is free and the desktop keeps {} MB", cfg.headroom_mb(sample.vram_total_mb)));
    }
    if let Some(free) = sample.ram_free_mb
        && free < RAM_TIGHT_MB
    {
        verdict.reasons.push(format!("only {free} MB of memory is available"));
    }
    if !verdict.reasons.is_empty() {
        verdict.answer = Answer::Reduce;
        verdict.max_concurrency = Some(1);
        verdict.batch_scale = Some(0.25);
    }
    verdict
}

/// The document served when this node has no load gate: nothing holds work back.
pub fn ungated(class: WorkClass) -> Value {
    json!({"answer": "proceed", "class": class.name(), "reasons": ["this node has no load gate configured"]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Sensors;
    use cogitator_core::config::GateConfig;
    use std::sync::{Arc, Mutex};

    struct Fixed(Arc<Mutex<Sample>>);

    impl Sensors for Fixed {
        fn sample(&self, _games: &[String]) -> Sample {
            self.0.lock().unwrap().clone()
        }
    }

    fn gate(sample: Sample) -> (Gate, Arc<Mutex<Sample>>) {
        let cell = Arc::new(Mutex::new(sample));
        let cfg = GateConfig { idle_secs: 300, vram_headroom_mb: 3000, games: vec!["Game.exe".into()], game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
        (Gate::with_sensors(cfg, Box::new(Fixed(cell.clone()))), cell)
    }

    fn quiet() -> Sample {
        Sample { idle_secs: 900, games: Vec::new(), vram_free_mb: Some(13000), vram_total_mb: Some(16303), vram_cogitator_mb: None, ram_free_mb: Some(40000), ..Sample::default() }
    }

    #[test]
    fn a_quiet_machine_lets_every_class_proceed() {
        let (g, _) = gate(quiet());
        for class in [WorkClass::Embed, WorkClass::Derive, WorkClass::VectorIndex] {
            let v = judge(&g, class, false);
            assert_eq!(v.answer, Answer::Proceed);
            assert!(v.reasons.is_empty() && v.retry_after_secs.is_none());
        }
    }

    #[test]
    fn a_game_stops_every_caller_including_one_a_person_waits_on() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().games = vec!["Game.exe".into()];
        for interactive in [false, true] {
            let v = judge(&g, WorkClass::Embed, interactive);
            assert_eq!(v.answer, Answer::Stop);
            assert_eq!(v.retry_after_secs, Some(60));
            assert!(v.reasons[0].contains("Game.exe"));
        }
    }

    #[test]
    fn the_owners_pause_stops_work_and_names_the_wait() {
        let (g, _) = gate(quiet());
        g.pause(std::time::Duration::from_secs(20));
        let v = judge(&g, WorkClass::VectorIndex, false);
        assert_eq!(v.answer, Answer::Stop);
        assert!(v.retry_after_secs.is_some_and(|s| (5..=20).contains(&s)));
        g.resume();
        assert_eq!(judge(&g, WorkClass::VectorIndex, false).answer, Answer::Proceed);
    }

    #[test]
    fn a_person_at_the_machine_defers_background_work_until_the_quiet_returns() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().idle_secs = 100;
        let v = judge(&g, WorkClass::Derive, false);
        assert_eq!(v.answer, Answer::Defer);
        assert_eq!(v.retry_after_secs, Some(200));
        let waiting = judge(&g, WorkClass::Embed, true);
        assert_eq!(waiting.answer, Answer::Proceed);
    }

    #[test]
    fn a_squeezed_desktop_asks_for_smaller_steps_not_a_halt() {
        let (g, cell) = gate(quiet());
        cell.lock().unwrap().vram_free_mb = Some(2000);
        let v = judge(&g, WorkClass::Embed, false);
        assert_eq!((v.answer, v.max_concurrency, v.batch_scale), (Answer::Reduce, Some(1), Some(0.25)));
        assert!(v.reasons[0].contains("2000 MB"));
        cell.lock().unwrap().vram_free_mb = Some(13000);
        cell.lock().unwrap().ram_free_mb = Some(1000);
        assert_eq!(judge(&g, WorkClass::Embed, false).answer, Answer::Reduce);
    }

    #[test]
    fn class_names_round_trip_and_unknown_ones_are_refused() {
        for name in ["embed", "derive", "vector-index"] {
            assert_eq!(WorkClass::parse(name).unwrap().name(), name);
        }
        assert!(WorkClass::parse("thumbnail").is_none());
    }
}
