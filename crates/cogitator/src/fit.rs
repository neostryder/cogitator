//! Will a quant fit, and how much of it can sit on the GPU?
//!
//! For one machine and one context size, every quant gets a tier: `gpu` (the whole model, its attention cache and the
//! working buffers fit inside the video-memory budget), `split` (some layers on the GPU and the rest in system memory),
//! `cpu` (essentially all in system memory) or `no`. From the tiers the module names a recommended quant, the highest
//! quality that fully offloads, and the next one up that can only be partly offloaded.
//!
//! Everything here is an estimate and the UI says so: memory is the weights plus a 16-bit attention cache plus a fixed
//! allowance for llama.cpp's working buffers, and a split puts the same share of every layer on the GPU.

use serde::Serialize;

/// llama.cpp's compute buffers and the CUDA or Metal context, in MB.
pub const COMPUTE_MB: u64 = 450;
/// System memory left for the operating system and other programs when layers spill out of video memory.
pub const OS_HEADROOM_MB: u64 = 6144;
/// A split that keeps less than this share on the GPU is, in practice, a CPU run.
const SPLIT_FLOOR_PCT: u32 = 8;
/// Above this quality, a larger quant costs memory and speed for a gain that is hard to measure.
pub const DIMINISHING_QUALITY: u32 = 92;

pub const CTX_OPTIONS: [u64; 8] = [2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144];

/// A machine as the browser sees it: the arbiter's memory budget plus what the platform reports.
#[derive(Debug, Clone, Serialize)]
pub struct HostSpec {
    pub name: String,
    pub up: bool,
    pub this_machine: bool,
    /// The ledger budget: video memory for a discrete GPU, the shared pool for Apple silicon, system memory for CPU-only.
    pub budget_mb: u64,
    pub free_mb: u64,
    /// System memory in MB; 0 when unknown.
    pub ram_mb: u64,
    pub unified: bool,
    /// `cuda`, `metal`, `cpu` or `unknown` (a peer on an older build does not say).
    pub backend: String,
    pub os: String,
    pub arch: String,
    pub gpu: Option<String>,
    pub platform_known: bool,
    /// The cabinet address of a peer, so the browser can send the owner there to install on it.
    pub url: Option<String>,
}

impl HostSpec {
    /// True or false when the platform is known, `None` when a peer has not said.
    pub fn apple_silicon(&self) -> Option<bool> {
        self.platform_known.then(|| self.os == "macos" && self.arch == "aarch64")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Gpu,
    Split,
    Cpu,
    No,
    /// The machine is down or its memory is not visible.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Assess {
    pub tier: Tier,
    /// What it would reserve: weights, projector, attention cache and working buffers.
    pub need_mb: u64,
    /// Share of the model on the GPU, 0 to 100.
    pub gpu_pct: u32,
    pub gpu_layers: Option<u32>,
    pub total_layers: Option<u32>,
    pub fits_now: bool,
    /// Budget minus need; negative when it does not fit the budget.
    pub headroom_mb: i64,
    pub speed: &'static str,
}

/// Judges one quant on one machine. `layers` is the model's layer count when known.
pub fn assess(need_mb: u64, layers: Option<u32>, host: &HostSpec) -> Assess {
    let headroom = host.budget_mb as i64 - need_mb as i64;
    let base = |tier, pct: u32, speed| Assess {
        tier,
        need_mb,
        gpu_pct: pct,
        gpu_layers: layers.map(|l| ((l as f64) * pct as f64 / 100.0).floor() as u32),
        total_layers: layers,
        fits_now: false,
        headroom_mb: headroom,
        speed,
    };
    if !host.up || host.budget_mb == 0 {
        return base(Tier::Unknown, 0, "unknown");
    }
    if host.backend == "cpu" {
        return if need_mb <= host.budget_mb { base(Tier::Cpu, 0, "slow") } else { base(Tier::No, 0, "unknown") };
    }
    if need_mb <= host.budget_mb {
        let mut a = base(Tier::Gpu, 100, "fast");
        a.fits_now = need_mb <= host.free_mb;
        return a;
    }
    if host.unified {
        return base(Tier::No, 0, "unknown");
    }
    let fixed = COMPUTE_MB.min(need_mb);
    let movable = (need_mb - fixed).max(1);
    let on_gpu = host.budget_mb.saturating_sub(fixed).min(movable);
    let pct = ((on_gpu as f64 / movable as f64) * 100.0).floor().clamp(0.0, 99.0) as u32;
    let to_ram = movable - on_gpu;
    let usable_ram = host.ram_mb.saturating_sub(OS_HEADROOM_MB);
    if host.ram_mb == 0 || to_ram > usable_ram {
        return base(Tier::No, pct, "unknown");
    }
    if pct < SPLIT_FLOOR_PCT {
        return base(Tier::Cpu, 0, "slow");
    }
    base(Tier::Split, pct, if pct >= 75 { "reduced" } else if pct >= 40 { "slow" } else { "very slow" })
}

/// The largest context option that still fits fully on the GPU with `fixed_mb` of weights and projector, or `None`.
pub fn max_gpu_context(fixed_mb: u64, host: &HostSpec, ceiling: u64, kv_mb: impl Fn(u64) -> u64) -> Option<u64> {
    if !host.up || host.budget_mb == 0 {
        return None;
    }
    CTX_OPTIONS.iter().rev().copied().filter(|c| *c <= ceiling.max(CTX_OPTIONS[0])).find(|c| fixed_mb + kv_mb(*c) + COMPUTE_MB <= host.budget_mb)
}

/// What the recommender needs to know about one variant.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub label: String,
    pub quality: u32,
    /// Cogitator can register it: a single file with a publisher hash.
    pub installable: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Recommendation {
    /// The pick: the best balance of quality and fit.
    pub recommended: Option<usize>,
    /// The highest-quality variant that fits fully on the GPU.
    pub best_gpu: Option<usize>,
    /// The highest-quality variant above `best_gpu` that fits only partly on the GPU.
    pub best_split: Option<usize>,
    pub reason: String,
}

fn mb(n: u64) -> String {
    if n >= 1000 { format!("{:.1} GB", n as f64 / 1000.0) } else { format!("{n} MB") }
}

/// Share of the model that should sit on the GPU before a partly offloaded quant counts as a comfortable choice.
const SPLIT_COMFORT_PCT: u32 = 50;

/// Quality rank under which a quant (Q3 and below) is not recommended for a partly offloaded model while a better one exists.
const SPLIT_QUALITY_FLOOR: u32 = 60;

/// The pick among partly offloaded quants, given `(quality, gpu_pct)` for each, highest quality first: the best quality
/// that keeps at least half the model on the GPU, else the one with the best mix of speed and fidelity. Fidelity above
/// the diminishing-returns cap counts for nothing, so a 27B model is not pushed to Q8 with most of it on the CPU.
fn split_pick(options: &[(u32, u32)]) -> Option<usize> {
    // Below this a quant is a last resort: it is only considered when nothing better can be partly offloaded.
    let usable: Vec<usize> = (0..options.len()).filter(|i| options[*i].0 >= SPLIT_QUALITY_FLOOR).collect();
    let pool: Vec<usize> = if usable.is_empty() { (0..options.len()).collect() } else { usable };
    if let Some(i) = pool.iter().copied().find(|i| options[*i].1 >= SPLIT_COMFORT_PCT) {
        return Some(i);
    }
    let score = |i: &usize| options[*i].0.min(DIMINISHING_QUALITY) as f64 * 0.4 + options[*i].1 as f64 * 0.6;
    pool.into_iter().max_by(|a, b| score(a).total_cmp(&score(b)))
}

/// `items` are sorted from highest quality to lowest. Indexes in the answer point into `items`.
pub fn recommend(items: &[(Candidate, Assess)], host: &HostSpec) -> Recommendation {
    let usable = |i: &usize| items[*i].0.installable;
    let all: Vec<usize> = (0..items.len()).filter(usable).collect();
    let by_tier = |t: Tier| -> Vec<usize> { all.iter().copied().filter(|i| items[*i].1.tier == t).collect() };
    let gpu = by_tier(Tier::Gpu);
    let split = by_tier(Tier::Split);
    let cpu = by_tier(Tier::Cpu);
    let mut rec = Recommendation { best_gpu: gpu.first().copied(), ..Default::default() };
    let floor = rec.best_gpu.map_or(0, |i| items[i].0.quality);
    rec.best_split = split.iter().copied().find(|i| items[*i].0.quality > floor);
    let name = |i: usize| items[i].0.label.as_str();
    let where_ = if host.unified { format!("{}'s shared memory", host.name) } else { format!("{}'s GPU", host.name) };

    if !gpu.is_empty() {
        let pick = gpu.iter().copied().find(|i| items[*i].0.quality <= DIMINISHING_QUALITY).unwrap_or(*gpu.last().expect("not empty"));
        rec.recommended = Some(pick);
        let top = gpu[0];
        rec.reason = if pick == top {
            format!("{} is the highest-quality quant that fits fully in {where_}, at about {}.", name(pick), mb(items[pick].1.need_mb))
        } else {
            format!(
                "On {}, {} is the best balance and fits fully in {where_} at about {}. {} also fits and keeps the most fidelity, but it needs {} more for a difference that is hard to measure.",
                host.name,
                name(pick),
                mb(items[pick].1.need_mb),
                name(top),
                mb(items[top].1.need_mb.saturating_sub(items[pick].1.need_mb))
            )
        };
        if let Some(s) = rec.best_split {
            rec.reason.push_str(&format!(" {} is the next step up, but only about {}% of it fits on the GPU.", name(s), items[s].1.gpu_pct));
        }
        return rec;
    }
    if !split.is_empty() {
        // No quant fits fully: balance quality against how much stays on the GPU.
        let options: Vec<(u32, u32)> = split.iter().map(|i| (items[*i].0.quality, items[*i].1.gpu_pct)).collect();
        let pick = split[split_pick(&options).expect("not empty")];
        rec.recommended = Some(pick);
        rec.reason = format!(
            "Nothing fits fully in {where_}. {} is the best compromise, with about {}% of the model on the GPU and the rest in system memory, so it runs slower than a model that fits.",
            name(pick),
            items[pick].1.gpu_pct
        );
        return rec;
    }
    if !cpu.is_empty() {
        let pick = cpu.iter().copied().find(|i| items[*i].0.quality <= DIMINISHING_QUALITY).unwrap_or(*cpu.last().expect("not empty"));
        rec.recommended = Some(pick);
        rec.reason = format!("{} has no GPU it can use, so {} runs from system memory only. It works, just more slowly.", host.name, name(pick));
        return rec;
    }
    let smallest = all.iter().copied().min_by_key(|i| items[*i].1.need_mb);
    rec.reason = match smallest {
        Some(i) => format!("Even the smallest quant, {}, needs about {}, more than {} can hold.", name(i), mb(items[i].1.need_mb), host.name),
        None => "Cogitator installs only single-file quants with a publisher hash, and this repository has none.".into(),
    };
    rec
}

/// Typical bits per weight and quality rank for the quants a repository usually offers, highest quality first.
const LADDER: [(&str, f64, u32); 8] =
    [("Q8_0", 8.5, 95), ("Q6_K", 6.56, 90), ("Q5_K_M", 5.69, 86), ("Q4_K_M", 4.89, 78), ("Q4_K_S", 4.58, 74), ("Q3_K_M", 3.91, 58), ("Q3_K_S", 3.5, 52), ("Q2_K", 3.35, 40)];

/// Attention cache for a model of `params_b` billion parameters when its real shape is not known yet, in MB.
pub fn rough_kv_mb(params_b: f64, ctx: u64) -> u64 {
    let kb_per_token = 130.0 * (params_b.max(0.1) / 8.0).powf(0.55);
    (kb_per_token * ctx as f64 / 1024.0).ceil() as u64
}

fn rough_layers(params_b: f64) -> u32 {
    (32.0 * (params_b.max(0.1) / 8.0).powf(0.45)).round().clamp(12.0, 100.0) as u32
}

#[derive(Debug, Clone, Serialize)]
pub struct CardFit {
    pub host: String,
    pub tier: Tier,
    /// The quant the estimate is about; empty when nothing fits.
    pub quant: String,
    pub need_mb: u64,
    pub gpu_pct: u32,
}

/// A quick per-machine estimate for a search-result card, from the parameter count alone: the best typical quant that
/// fully fits, else the best one that partly fits. `bits` overrides the ladder for formats with one fixed width (MLX).
pub fn card_fit(params_b: f64, bits: Option<f64>, ctx: u64, host: &HostSpec) -> CardFit {
    let none = CardFit { host: host.name.clone(), tier: Tier::No, quant: String::new(), need_mb: 0, gpu_pct: 0 };
    if !host.up || host.budget_mb == 0 {
        return CardFit { tier: Tier::Unknown, ..none };
    }
    let kv = rough_kv_mb(params_b, ctx);
    let layers = Some(rough_layers(params_b));
    let mut ladder: Vec<(String, f64)> = LADDER.iter().map(|(q, b, _)| (q.to_string(), *b)).collect();
    if let Some(b) = bits {
        ladder = vec![(format!("{}-bit", b as u32), b + 0.3)];
    }
    let need = |bpw: f64| (params_b * 125.0 * bpw).ceil() as u64 + kv + COMPUTE_MB;
    let judged: Vec<(String, Assess)> = ladder.iter().map(|(q, bpw)| (q.clone(), assess(need(*bpw), layers, host))).collect();
    let splits: Vec<&(String, Assess)> = judged.iter().filter(|(_, a)| a.tier == Tier::Split).collect();
    let options: Vec<(u32, u32)> = splits.iter().map(|(q, a)| (LADDER.iter().find(|(l, _, _)| l == q).map_or(DIMINISHING_QUALITY, |(_, _, rank)| *rank), a.gpu_pct)).collect();
    let best_split = split_pick(&options).map(|i| splits[i]);
    let pick = judged.iter().find(|(_, a)| a.tier == Tier::Gpu).or(best_split).or_else(|| judged.iter().find(|(_, a)| a.tier == Tier::Cpu));
    match pick {
        Some((q, a)) => CardFit { host: host.name.clone(), tier: a.tier, quant: q.clone(), need_mb: a.need_mb, gpu_pct: a.gpu_pct },
        None => CardFit { need_mb: judged.last().map_or(0, |(_, a)| a.need_mb), ..none },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(budget: u64, free: u64, ram: u64) -> HostSpec {
        HostSpec {
            name: "alpha".into(),
            up: true,
            this_machine: true,
            budget_mb: budget,
            free_mb: free,
            ram_mb: ram,
            unified: false,
            backend: "cuda".into(),
            os: "windows".into(),
            arch: "x86_64".into(),
            gpu: None,
            platform_known: true,
            url: None,
        }
    }

    #[test]
    fn tiers_follow_the_budget() {
        let h = host(12_000, 9_000, 64_000);
        let gpu = assess(8_000, Some(40), &h);
        assert_eq!((gpu.tier, gpu.gpu_pct, gpu.fits_now), (Tier::Gpu, 100, true));
        assert_eq!(gpu.headroom_mb, 4_000);
        let busy = assess(10_000, Some(40), &h);
        assert_eq!((busy.tier, busy.fits_now), (Tier::Gpu, false), "fits the budget, but not the memory free right now");
        let split = assess(16_000, Some(40), &h);
        assert_eq!(split.tier, Tier::Split);
        // (12,000 - 450) / (16,000 - 450) = 74 percent of 40 layers.
        assert_eq!((split.gpu_pct, split.gpu_layers), (74, Some(29)));
        assert_eq!(split.speed, "slow");
        assert!(split.headroom_mb < 0);
    }

    #[test]
    fn a_split_needs_system_memory_for_the_rest() {
        let tight = host(12_000, 12_000, 16_000);
        assert_eq!(assess(30_000, Some(60), &tight).tier, Tier::No, "the rest would not fit beside the operating system");
        let unknown_ram = host(12_000, 12_000, 0);
        assert_eq!(assess(16_000, None, &unknown_ram).tier, Tier::No);
        let mostly_cpu = host(2_000, 2_000, 64_000);
        assert_eq!(assess(40_000, Some(60), &mostly_cpu).tier, Tier::Cpu);
    }

    #[test]
    fn apple_silicon_has_one_pool() {
        let mut m = host(11_000, 6_000, 16_000);
        m.unified = true;
        m.backend = "metal".into();
        m.os = "macos".into();
        m.arch = "aarch64".into();
        assert_eq!(assess(9_000, Some(32), &m).tier, Tier::Gpu);
        assert_eq!(assess(14_000, Some(32), &m).tier, Tier::No, "there is no separate system memory to spill into");
        assert_eq!(m.apple_silicon(), Some(true));
        let mut old = host(1, 1, 1);
        old.platform_known = false;
        assert_eq!(old.apple_silicon(), None);
    }

    #[test]
    fn a_machine_that_is_down_or_blind_is_unknown() {
        let mut h = host(12_000, 12_000, 64_000);
        h.up = false;
        assert_eq!(assess(1_000, None, &h).tier, Tier::Unknown);
        assert_eq!(assess(1_000, None, &host(0, 0, 64_000)).tier, Tier::Unknown);
    }

    fn ladder(h: &HostSpec) -> Vec<(Candidate, Assess)> {
        // F16 15 GB, Q8_0 8 GB, Q6_K 6.2 GB, Q4_K_M 4.4 GB, Q2_K 2.6 GB, all with the 450 MB allowance already in.
        [("F16", 99, 15_000u64), ("Q8_0", 95, 8_000), ("Q6_K", 90, 6_200), ("Q4_K_M", 78, 4_400), ("Q2_K", 40, 2_600)]
            .into_iter()
            .map(|(l, q, need)| (Candidate { label: l.into(), quality: q, installable: true }, assess(need, Some(32), h)))
            .collect()
    }

    #[test]
    fn recommends_the_best_balance_that_fits_fully() {
        let h = host(9_000, 9_000, 64_000);
        let items = ladder(&h);
        let r = recommend(&items, &h);
        assert_eq!(r.best_gpu, Some(1), "Q8_0 is the highest that fits fully");
        assert_eq!(r.recommended, Some(2), "Q6_K gives the same quality in practice for less memory");
        assert_eq!(r.best_split, Some(0), "F16 is the next step up and can only be partly offloaded");
        assert!(r.reason.contains("Q6_K is the best balance") && r.reason.contains("Q8_0 also fits and keeps") && r.reason.contains("F16 is the next step up"), "{}", r.reason);
    }

    #[test]
    fn recommends_the_top_when_it_is_also_the_cap() {
        let h = host(7_000, 7_000, 64_000);
        let r = recommend(&ladder(&h), &h);
        assert_eq!((r.best_gpu, r.recommended), (Some(2), Some(2)));
        assert!(r.reason.starts_with("Q6_K is the highest-quality quant that fits fully"), "{}", r.reason);
    }

    #[test]
    fn when_only_a_high_quant_fits_it_is_the_cheapest_of_them() {
        let h = host(20_000, 20_000, 64_000);
        let items = vec![
            (Candidate { label: "F16".into(), quality: 99, installable: true }, assess(15_000, None, &h)),
            (Candidate { label: "Q8_0".into(), quality: 95, installable: true }, assess(8_000, None, &h)),
        ];
        assert_eq!(recommend(&items, &h).recommended, Some(1));
    }

    #[test]
    fn falls_back_to_a_split_and_then_to_nothing() {
        let small = host(3_000, 3_000, 64_000);
        let items = ladder(&small);
        let r = recommend(&items, &small);
        assert_eq!(r.best_gpu, Some(4));
        let tiny = host(1_000, 1_000, 6_500);
        let none = recommend(&ladder(&tiny), &tiny);
        assert!(none.recommended.is_none() && none.reason.contains("Even the smallest quant, Q2_K"), "{}", none.reason);
        let mid = host(5_000, 5_000, 64_000);
        let mut items = ladder(&mid);
        items.truncate(2);
        let r = recommend(&items, &mid);
        assert!(r.best_gpu.is_none());
        let pick = r.recommended.expect("a split is the compromise");
        assert!(items[pick].1.tier == Tier::Split && r.reason.contains("Nothing fits fully"), "{}", r.reason);
    }

    #[test]
    fn files_cogitator_cannot_install_are_never_recommended() {
        let h = host(20_000, 20_000, 64_000);
        let mut items = ladder(&h);
        for it in &mut items {
            it.0.installable = it.0.label != "Q4_K_M";
        }
        let r = recommend(&items, &h);
        assert_ne!(r.recommended, Some(3));
        assert_eq!(r.best_gpu, Some(0));
    }

    #[test]
    fn finds_the_largest_context_that_fits() {
        let h = host(8_000, 8_000, 64_000);
        let kv = |ctx: u64| ctx / 8; // 1 MB per 8 tokens
        // 6,000 weights + 450 buffers leaves 1,550 MB: 8192 tokens cost 1,024, 16384 cost 2,048.
        assert_eq!(max_gpu_context(6_000, &h, 262_144, kv), Some(8192));
        assert_eq!(max_gpu_context(6_000, &h, 4096, kv), Some(4096), "capped by what the model was trained for");
        assert_eq!(max_gpu_context(7_900, &h, 262_144, kv), None);
    }

    #[test]
    fn card_estimates_name_the_quant_that_fits() {
        let h = host(15_000, 15_000, 64_000);
        let small = card_fit(8.0, None, 8192, &h);
        assert_eq!((small.tier, small.quant.as_str()), (Tier::Gpu, "Q8_0"));
        let big = card_fit(70.0, None, 8192, &h);
        assert_eq!(big.tier, Tier::Split);
        let huge = card_fit(400.0, None, 8192, &h);
        assert_eq!(huge.tier, Tier::No);
        let mlx = card_fit(8.0, Some(4.0), 8192, &h);
        assert_eq!(mlx.quant, "4-bit");
        assert!(rough_kv_mb(8.0, 8192) > 900 && rough_kv_mb(8.0, 8192) < 1200);
    }

    #[test]
    fn a_big_model_card_prefers_a_mid_quant_over_q8_mostly_on_the_cpu() {
        let h = host(7_100, 7_100, 64_000);
        let c = card_fit(27.0, None, 8192, &h);
        assert_eq!(c.tier, Tier::Split);
        assert_ne!(c.quant, "Q8_0", "a 27B model at Q8 would sit mostly in system memory");
        assert!(c.gpu_pct >= 30, "{c:?}");
    }
}
