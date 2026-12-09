//! Takes a Hugging Face model page and works out what Cogitator can do with it: which file is the best variant for
//! each machine, how recent the model is, whether a newer one exists, and what an owner-pinned catalog entry for it
//! would look like (the commit and the publisher's SHA-256 of every file, captured at that moment).
//!
//! Everything judged here is an estimate or a heuristic and says so: quality ranks come from general llama.cpp
//! experience, memory is the weights plus a cache allowance, and "a newer one exists" is a name and card check.

use cogitator_core::catalog::{Catalog, CatalogError, CatalogFile, CatalogModel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("{0}")]
    BadInput(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Upstream(String),
    /// The page changed between the review and the pin.
    #[error("{0}")]
    Changed(String),
    #[error("{0}")]
    Invalid(String),
}

impl From<CatalogError> for ResolveError {
    fn from(e: CatalogError) -> Self {
        ResolveError::Invalid(e.to_string())
    }
}

/// What a machine can hold, as the arbiter sees it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostBudget {
    pub name: String,
    pub up: bool,
    pub budget_mb: u64,
    pub free_mb: u64,
    #[serde(skip)]
    pub loaded: Option<Vec<cogitator_core::ledger::Entry>>,
    #[serde(skip)]
    pub class: cogitator_core::keys::Class,
    #[serde(skip)]
    pub priorities: std::collections::HashMap<String, u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Variant {
    pub path: String,
    pub quant: String,
    pub size: u64,
    pub sha256: Option<String>,
    /// 0 to 100, higher is closer to the original weights. An estimate from general experience.
    pub quality: u32,
    /// More than one file: Cogitator cannot register a split model yet.
    pub shards: u32,
    /// The ledger memory this variant would reserve, with its projector.
    pub est_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileRef {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Pick {
    pub path: String,
    pub quant: String,
    pub est_mb: u64,
    pub fits_now: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostPick {
    pub host: String,
    pub up: bool,
    pub budget_mb: u64,
    pub free_mb: u64,
    pub pick: Option<Pick>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sibling {
    pub repo: String,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recency {
    pub last_modified: Option<String>,
    pub created_at: Option<String>,
    pub age_days: Option<i64>,
    /// `fresh` (120 days or less), `aging` (a year or less), `stale`, or `newer-exists`.
    pub verdict: String,
    pub newer: Vec<Sibling>,
    /// Sentences from the model card that suggest it has been replaced, quoted as written.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolved {
    pub repo: String,
    pub url: String,
    pub revision: String,
    pub license: String,
    pub base_model: Option<String>,
    pub gated: bool,
    pub kind: String,
    pub servable: bool,
    pub not_servable_reason: Option<String>,
    pub architecture: Option<String>,
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    pub pipeline: Option<String>,
    pub tags: Vec<String>,
    /// Parameter count from the repository's GGUF header listing, when Hugging Face has one.
    pub gguf_total: Option<u64>,
    pub context_length: Option<u64>,
    /// The opening of the model card, plain text.
    pub summary: Option<String>,
    pub recency: Recency,
    pub variants: Vec<Variant>,
    pub mmproj: Option<FileRef>,
    pub hosts: Vec<HostPick>,
    pub suggested_id: String,
    pub suggested_title: String,
    pub in_catalog: Option<String>,
}

/// `owner/repo` from a pasted page address, `hf:owner/repo`, or the bare form.
pub fn parse_repo(input: &str) -> Result<String, ResolveError> {
    let t = input.trim();
    let t = t.strip_prefix("hf:").unwrap_or(t);
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    let t = t.strip_prefix("www.").unwrap_or(t);
    let t = t.strip_prefix("huggingface.co/").or_else(|| t.strip_prefix("hf.co/")).unwrap_or(t);
    let mut parts = t.split(['/', '?', '#']).filter(|p| !p.is_empty());
    let (Some(owner), Some(name)) = (parts.next(), parts.next()) else {
        return Err(ResolveError::BadInput("paste the address of a Hugging Face model page, such as huggingface.co/owner/name".into()));
    };
    let ok = |s: &str| !s.is_empty() && s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !ok(owner) || !ok(name) || matches!(owner, "datasets" | "spaces" | "models" | "api" | "docs") {
        return Err(ResolveError::BadInput("that does not look like a Hugging Face model page".into()));
    }
    Ok(format!("{owner}/{name}"))
}

/// The quantization named in a file name, as shown to the owner.
pub fn parse_quant(file: &str) -> String {
    let stem = file.rsplit('/').next().unwrap_or(file);
    let stem = stem.strip_suffix(".gguf").unwrap_or(stem);
    let tokens: Vec<&str> = stem.split(['-', '.']).collect();
    for (i, t) in tokens.iter().enumerate().rev() {
        let l = t.to_ascii_lowercase();
        if is_quant_token(&l) {
            let ud = i > 0 && tokens[i - 1].eq_ignore_ascii_case("ud");
            return format!("{}{}", if ud { "UD-" } else { "" }, t.to_ascii_uppercase());
        }
    }
    "full".to_string()
}

fn is_quant_token(l: &str) -> bool {
    if matches!(l, "bf16" | "f16" | "f32" | "mxfp4" | "mxfp4_moe") {
        return true;
    }
    let rest = l.strip_prefix("iq").or_else(|| l.strip_prefix("tq")).or_else(|| l.strip_prefix('q'));
    matches!(rest, Some(r) if r.as_bytes().first().is_some_and(u8::is_ascii_digit) && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// 0 to 100. The order is the usual one for llama.cpp quants; a dynamic (UD) build ranks a little above its plain sibling.
pub fn quality(quant: &str) -> u32 {
    let ud = quant.starts_with("UD-");
    let q = quant.trim_start_matches("UD-");
    let base = match q {
        "F32" => 100,
        "BF16" | "F16" => 99,
        "Q8_0" | "Q8_K_XL" => 95,
        "Q6_K_L" => 91,
        "Q6_K" | "Q6_K_XL" => 90,
        "Q5_K_L" => 88,
        "Q5_K_M" | "Q5_K_XL" => 86,
        "Q5_K_S" | "Q5_1" => 84,
        "Q5_0" => 82,
        "Q4_K_L" => 80,
        "Q4_K_M" | "Q4_K_XL" => 78,
        "IQ4_NL" => 76,
        "Q4_K_S" | "IQ4_XS" => 74,
        "Q4_1" => 72,
        "Q4_0" => 70,
        "MXFP4" | "MXFP4_MOE" => 72,
        "Q3_K_L" => 62,
        "IQ3_M" => 60,
        "Q3_K_M" | "Q3_K_XL" => 58,
        "IQ3_S" | "IQ3_XS" | "Q3_K_S" => 52,
        "IQ3_XXS" => 48,
        "Q2_K" | "Q2_K_L" | "Q2_K_XL" | "IQ2_M" => 40,
        "IQ2_S" | "IQ2_XS" | "Q2_K_S" => 36,
        "IQ2_XXS" => 30,
        "TQ2_0" => 24,
        "IQ1_M" | "IQ1_S" | "TQ1_0" => 20,
        "full" => 90,
        _ => 50,
    };
    if ud { (base + 2).min(100) } else { base }
}

/// Memory the ledger should reserve for a variant. ESTIMATE: the weights and projector plus 15 percent and a 300 MB
/// cache allowance for text models; a CPU embedder reserves nothing; speech models run roughly twice their size.
pub fn estimate_mb(kind: &str, weights: u64, mmproj: u64) -> u64 {
    let mb = |b: u64| b.div_ceil(1_000_000);
    match kind {
        "embedding" => 0,
        "speech" | "speech-diarize" => mb(weights) * 8 / 5 + 600,
        _ => mb(weights + mmproj) * 115 / 100 + 300,
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Days since 1970-01-01 of an RFC 3339 timestamp, ignoring the time of day.
pub(crate) fn day_of(ts: &str) -> Option<i64> {
    let date = ts.get(..10)?;
    let mut p = date.split('-').map(|s| s.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    Some(days_from_civil(y, m, d))
}

pub(crate) fn today() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64 / 86400).unwrap_or(0)
}

/// The family of a repo name: its leading word, its version, and its size tokens ("e4b", "12b").
pub fn family_of(name: &str) -> Option<(String, Vec<u32>, Vec<String>)> {
    let lower = name.to_ascii_lowercase();
    let prefix: String = lower.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    if prefix.len() < 3 {
        return None;
    }
    let rest = &lower[prefix.len()..];
    let tokens: Vec<&str> = lower.split(['-', '_', ' ']).filter(|t| !t.is_empty()).collect();
    let numeric = |s: &str| -> Option<Vec<u32>> {
        let parts: Vec<Option<u32>> = s.split('.').map(|p| p.parse().ok()).collect();
        if parts.is_empty() || parts.iter().any(Option::is_none) { None } else { Some(parts.into_iter().flatten().collect()) }
    };
    let attached = {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        numeric(digits.trim_end_matches('.'))
    };
    let version = attached
        .or_else(|| tokens.get(1).and_then(|t| numeric(t)))
        .or_else(|| tokens.iter().find_map(|t| t.strip_prefix('v').and_then(numeric)))?;
    let sizes = tokens
        .iter()
        .filter(|t| {
            let t = t.strip_prefix('e').unwrap_or(t);
            t.strip_suffix('b').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        })
        .map(|t| t.to_string())
        .collect();
    Some((prefix, version, sizes))
}

/// Sibling repos of the same family with a higher version, from a Hugging Face search listing.
pub fn newer_siblings(repo: &str, listing: &Value) -> Vec<Sibling> {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let Some((prefix, version, sizes)) = family_of(name) else { return Vec::new() };
    let ours_gguf = name.to_ascii_lowercase().contains("gguf");
    let mut found: Vec<(Vec<u32>, Sibling)> = Vec::new();
    for item in listing.as_array().into_iter().flatten() {
        let Some(id) = item["id"].as_str().or_else(|| item["modelId"].as_str()) else { continue };
        if id == repo {
            continue;
        }
        let other = id.rsplit('/').next().unwrap_or(id);
        let Some((p, v, s)) = family_of(other) else { continue };
        if p != prefix || v <= version || other.to_ascii_lowercase().contains("gguf") != ours_gguf {
            continue;
        }
        if !sizes.is_empty() && !sizes.iter().any(|x| s.contains(x)) {
            continue;
        }
        found.push((v, Sibling { repo: id.to_string(), last_modified: item["lastModified"].as_str().map(str::to_string) }));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, s)| s).take(3).collect()
}

const SUPERSEDED_HINTS: &[&str] =
    &["superseded", "deprecated", "obsolete", "replaced by", "successor", "newer version", "newer release", "no longer maintained", "succeeded by"];

/// `[label](address)` becomes `label`, so a README's links read as plain words on a card.
fn strip_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match after.find("](").and_then(|c| after[c + 2..].find(')').map(|e| (c, c + 2 + e))) {
            Some((c, end)) => {
                out.push_str(&rest[..open]);
                out.push_str(&after[..c]);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The first paragraph of a model card's prose: no front matter, headings, images, tables, code, lists or markup.
pub fn card_summary(readme: &str) -> Option<String> {
    let body = readme.strip_prefix("---").and_then(|r| r.split_once("
---")).map(|(_, b)| b).unwrap_or(readme);
    let mut fenced = false;
    let mut para = String::new();
    for line in body.lines().take(300) {
        let l = line.trim();
        if l.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let skip = fenced || l.starts_with('#') || l.starts_with('<') || l.starts_with('|') || l.starts_with("![") || l.starts_with("---") || l.starts_with("* ") || l.starts_with("- ") || l.starts_with("> ");
        if l.is_empty() || skip {
            if para.chars().count() >= 60 {
                break;
            }
            para.clear();
            continue;
        }
        if !para.is_empty() {
            para.push(' ');
        }
        para.push_str(l);
    }
    let text: String = strip_links(&para).replace(['*', '`'], "");
    if text.chars().count() < 30 {
        return None;
    }
    let mut out: String = text.chars().take(420).collect();
    if text.chars().count() > 420 {
        out.push_str("...");
    }
    Some(out)
}

/// Sentences of a model card that hint the model has been replaced, quoted as written (at most three).
pub fn superseded_notes(readme: &str) -> Vec<String> {
    let body = readme.strip_prefix("---").and_then(|r| r.split_once("\n---")).map(|(_, b)| b).unwrap_or(readme);
    let mut out = Vec::new();
    let mut fenced = false;
    for line in body.lines().take(400) {
        let l = line.trim();
        let lower = l.to_ascii_lowercase();
        if l.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced || l.is_empty() || l.starts_with('<') {
            continue;
        }
        if SUPERSEDED_HINTS.iter().any(|h| lower.contains(h)) {
            let mut s: String = l.chars().take(200).collect();
            if l.chars().count() > 200 {
                s.push_str("...");
            }
            out.push(s);
            if out.len() == 3 {
                break;
            }
        }
    }
    out
}

pub(crate) fn kind_of(info: &Value) -> (String, bool, Option<String>) {
    let library = info["library_name"].as_str().unwrap_or("");
    let pipeline = info["pipeline_tag"].as_str().unwrap_or("");
    let tags: Vec<&str> = info["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let has_gguf = tags.contains(&"gguf") || !info["gguf"].is_null();
    if library == "transcribe.cpp" {
        let diarize = tags.iter().any(|t| t.contains("diariz")) || info["id"].as_str().is_some_and(|i| i.to_ascii_lowercase().contains("diarize"));
        let kind = if diarize { "speech-diarize" } else { "speech" };
        return (kind.into(), true, None);
    }
    if !has_gguf {
        return ("text".into(), false, Some("this repository has no GGUF files; Cogitator serves GGUF models through llama.cpp and transcribe.cpp models through its speech adapter".into()));
    }
    match pipeline {
        "feature-extraction" | "sentence-similarity" => ("embedding".into(), true, None),
        "automatic-speech-recognition" | "text-to-speech" | "text-to-audio" | "audio-to-audio" => (
            "speech".into(),
            false,
            Some("this is a speech model in a format Cogitator's speech adapter does not read (it reads transcribe.cpp models); step 11's run-this-command adapter would widen that".into()),
        ),
        "text-to-image" | "image-to-image" | "text-to-video" | "image-to-video" | "unconditional-image-generation" => (
            "text".into(),
            false,
            Some("image and video generation needs an engine such as Comfy, which arrives with step 11".into()),
        ),
        _ => ("text".into(), true, None),
    }
}

/// Splits the tree's files into weights variants and a projector, skipping speculative-decoding drafters.
fn variants_of(tree: &Value, kind: &str) -> (Vec<Variant>, Option<FileRef>) {
    struct Raw {
        path: String,
        size: u64,
        sha: Option<String>,
    }
    let mut weights: Vec<Raw> = Vec::new();
    let mut projectors: Vec<Raw> = Vec::new();
    for item in tree.as_array().into_iter().flatten() {
        if item["type"].as_str() != Some("file") {
            continue;
        }
        let Some(path) = item["path"].as_str() else { continue };
        let lower = path.to_ascii_lowercase();
        let file = lower.rsplit('/').next().unwrap_or(&lower);
        if !file.ends_with(".gguf") || file.starts_with("mtp") || lower.starts_with("mtp/") || lower.contains("/mtp/") || file.contains("imatrix") {
            continue;
        }
        let size = item["lfs"]["size"].as_u64().or_else(|| item["size"].as_u64()).unwrap_or(0);
        let raw = Raw { path: path.to_string(), size, sha: item["lfs"]["oid"].as_str().map(str::to_string) };
        if file.contains("mmproj") { projectors.push(raw) } else { weights.push(raw) }
    }
    // Prefer a half-precision projector: it is the usual pairing and the smallest that loses nothing visible.
    projectors.sort_by_key(|p| {
        let l = p.path.to_ascii_lowercase();
        if l.contains("f16") && !l.contains("bf16") { 0 } else if l.contains("bf16") { 1 } else if l.contains("q8") { 2 } else { 3 }
    });
    let mmproj = projectors.into_iter().next().map(|p| FileRef { path: p.path, size: p.size, sha256: p.sha });
    let mmproj_size = mmproj.as_ref().map_or(0, |m| m.size);

    let mut groups: Vec<(String, Vec<Raw>, u32)> = Vec::new();
    for w in weights {
        let stem = w.path.trim_end_matches(".gguf").to_string();
        let (key, shards) = match shard_suffix(&stem) {
            Some((base, total)) => (base, total),
            None => (stem, 1),
        };
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1.push(w),
            None => groups.push((key, vec![w], shards)),
        }
    }
    let mut variants: Vec<Variant> = groups
        .into_iter()
        .map(|(_, mut files, shards)| {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let quant = parse_quant(&files[0].path);
            let size: u64 = files.iter().map(|f| f.size).sum();
            Variant {
                path: files[0].path.clone(),
                quality: quality(&quant),
                quant,
                size,
                sha256: if shards > 1 { None } else { files[0].sha.clone() },
                shards,
                est_mb: estimate_mb(kind, size, mmproj_size),
            }
        })
        .collect();
    variants.sort_by(|a, b| b.quality.cmp(&a.quality).then(b.size.cmp(&a.size)));
    (variants, mmproj)
}

/// `name-00001-of-00004` gives `("name", 4)`.
fn shard_suffix(stem: &str) -> Option<(String, u32)> {
    let (head, tail) = stem.rsplit_once("-of-")?;
    let total: u32 = tail.parse().ok()?;
    let (base, part) = head.rsplit_once('-')?;
    part.parse::<u32>().ok()?;
    Some((base.to_string(), total))
}

fn thousands(n: u64) -> String {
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

/// Chooses the best variant that fits each machine's budget, and says why.
pub fn pick_for_hosts(variants: &[Variant], hosts: &[HostBudget], kind: &str, has_projector: bool) -> Vec<HostPick> {
    let usable: Vec<&Variant> = variants.iter().filter(|v| v.shards == 1 && v.sha256.is_some()).collect();
    hosts
        .iter()
        .map(|h| {
            let mut out = HostPick { host: h.name.clone(), up: h.up, budget_mb: h.budget_mb, free_mb: h.free_mb, pick: None, note: None };
            if !h.up {
                out.note = Some("this machine is offline, so its budget is not known".into());
                return out;
            }
            if h.budget_mb == 0 && kind != "embedding" {
                out.note = Some("this machine's memory budget is not visible (the peer needs a manage key here), so no variant is chosen for it".into());
                return out;
            }
            if usable.is_empty() {
                out.note = Some("no single-file variant with a publisher hash to choose from".into());
                return out;
            }
            let budget = h.budget_mb;
            let fit = usable.iter().find(|v| kind == "embedding" || v.est_mb <= budget);
            let Some(v) = fit else {
                let smallest = usable.iter().min_by_key(|v| v.est_mb).expect("usable is not empty");
                out.note = Some(format!(
                    "even the smallest variant ({}) needs about {} MB and {}'s budget is {} MB",
                    smallest.quant,
                    thousands(smallest.est_mb),
                    h.name,
                    thousands(budget)
                ));
                return out;
            };
            let above = usable.iter().filter(|u| u.quality > v.quality).min_by_key(|u| u.quality);
            let mut reason = if kind == "embedding" {
                format!("{} is the highest quality; an embedder runs on the CPU and reserves no GPU memory", v.quant)
            } else if above.is_none() {
                format!(
                    "{} is the highest quality in this repository and fits {}'s {} MB budget at about {} MB{}",
                    v.quant,
                    h.name,
                    thousands(budget),
                    thousands(v.est_mb),
                    if has_projector { " with its projector" } else { "" }
                )
            } else {
                let a = above.expect("checked above");
                format!(
                    "{} is the highest quality that fits {}'s {} MB budget at about {} MB; the next one up, {}, needs about {} MB",
                    v.quant,
                    h.name,
                    thousands(budget),
                    thousands(v.est_mb),
                    a.quant,
                    thousands(a.est_mb)
                )
            };
            let fits_now = v.est_mb <= h.free_mb || kind == "embedding";
            if !fits_now {
                use cogitator_core::ledger::{Admission, Ledger};
                if let Some(loaded) = &h.loaded {
                    let mut ledger = Ledger::new(h.budget_mb);
                    for entry in loaded {
                        ledger.add(entry.clone());
                    }
                    match ledger.plan_for("", v.est_mb, h.priorities.get(kind).copied().unwrap_or(1), h.class) {
                        Admission::Evict(ids) => {
                            let names: Vec<String> = ids.iter().map(|id| {
                                let busy = loaded.iter().any(|e| e.id == *id && e.in_flight > 0);
                                format!("{id}{}", if busy { " (busy automated work)" } else { "" })
                            }).collect();
                            reason.push_str(&format!("; loading it would unload {}", names.join(", ")));
                        }
                        Admission::NoCapacity => reason.push_str("; loading it must wait for memory that this request cannot reclaim"),
                        Admission::Fits => {}
                    }
                } else {
                    reason.push_str("; loading it would need to free memory on this host");
                }
            }
            out.pick = Some(Pick { path: v.path.clone(), quant: v.quant.clone(), est_mb: v.est_mb, fits_now, reason });
            out
        })
        .collect()
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

pub(crate) fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(25)).user_agent("cogitator").build().expect("http client")
}

pub(crate) async fn get_json(client: &reqwest::Client, url: &str, what: &str) -> Result<Value, ResolveError> {
    // One retry: a connection that Hugging Face drops mid-handshake usually works the second time.
    let resp = match client.get(url).send().await {
        Ok(r) => r,
        Err(_) => {
            tokio::time::sleep(Duration::from_millis(400)).await;
            client.get(url).send().await.map_err(|e| ResolveError::Upstream(format!("cannot reach Hugging Face for {what}: {e}")))?
        }
    };
    match resp.status().as_u16() {
        200..=299 => resp.json().await.map_err(|e| ResolveError::Upstream(format!("unreadable answer for {what}: {e}"))),
        401 | 403 => Err(ResolveError::NotFound(format!("{what} is private or gated; Cogitator cannot download it without an account"))),
        404 => Err(ResolveError::NotFound(format!("{what} was not found on Hugging Face"))),
        s => Err(ResolveError::Upstream(format!("Hugging Face answered {s} for {what}"))),
    }
}

/// Reads a page and analyses it against the machines in `hosts`. `catalog` is checked for an entry that already pins this repo.
pub async fn resolve(endpoint: &str, input: &str, hosts: &[HostBudget], data_dir: &Path) -> Result<Resolved, ResolveError> {
    let repo = parse_repo(input)?;
    let client = http();
    let info = get_json(&client, &format!("{endpoint}/api/models/{repo}"), &repo).await?;
    let revision = info["sha"].as_str().ok_or_else(|| ResolveError::Upstream("no commit in the repository info".into()))?.to_string();
    let gated = !matches!(&info["gated"], Value::Bool(false) | Value::Null);
    let tree = get_json(&client, &format!("{endpoint}/api/models/{repo}/tree/{revision}?recursive=true"), "the file list").await?;
    let readme = match client.get(format!("{endpoint}/{repo}/raw/{revision}/README.md")).send().await {
        Ok(r) if r.status().is_success() => {
            let b = r.bytes().await.unwrap_or_default();
            String::from_utf8_lossy(&b[..b.len().min(60_000)]).into_owned()
        }
        _ => String::new(),
    };

    let name = repo.rsplit('/').next().unwrap_or(&repo);
    let owner = repo.split('/').next().unwrap_or("");
    let base_model = match &info["cardData"]["base_model"] {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.first().and_then(Value::as_str).map(str::to_string),
        _ => info["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|t| t.strip_prefix("base_model:")).filter(|t| !t.starts_with("quantized:") && !t.starts_with("finetune:")).map(str::to_string),
    };
    // A newer sibling may come from the repo's own publisher or from the model's original authors.
    let mut owners = vec![owner.to_string()];
    if let Some(b) = base_model.as_deref().and_then(|b| b.split('/').next())
        && b != owner {
            owners.push(b.to_string());
        }
    let mut newer: Vec<Sibling> = Vec::new();
    if let Some((prefix, _, _)) = family_of(name) {
        for o in &owners {
            let url = format!("{endpoint}/api/models?author={o}&search={prefix}&sort=lastModified&direction=-1&limit=60");
            if let Ok(listing) = get_json(&client, &url, "related models").await {
                for s in newer_siblings(&repo, &listing) {
                    if !newer.iter().any(|n| n.repo == s.repo) {
                        newer.push(s);
                    }
                }
            }
        }
    }
    let notes = superseded_notes(&readme);
    let last_modified = info["lastModified"].as_str().map(str::to_string);
    let created_at = info["createdAt"].as_str().map(str::to_string);
    let age_days = last_modified.as_deref().and_then(day_of).map(|d| today() - d);
    let verdict = if !newer.is_empty() {
        "newer-exists"
    } else {
        match age_days {
            Some(d) if d <= 120 => "fresh",
            Some(d) if d <= 365 => "aging",
            Some(_) => "stale",
            None => "unknown",
        }
    };

    let (kind, mut servable, mut why_not) = kind_of(&info);
    let (variants, mmproj) = if servable || kind == "speech" { variants_of(&tree, &kind) } else { (Vec::new(), None) };
    if servable && variants.is_empty() {
        servable = false;
        why_not = Some("no GGUF weights files were found in this repository".into());
    }
    if servable && gated {
        servable = false;
        why_not = Some("this repository is gated: it needs an accepted license and an account token that Cogitator does not hold".into());
    }
    let picks = pick_for_hosts(&variants, hosts, &kind, mmproj.is_some());
    let license = info["cardData"]["license"]
        .as_str()
        .map(str::to_string)
        .or_else(|| info["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|t| t.strip_prefix("license:")).map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let in_catalog = Catalog::for_data(data_dir).models.iter().find(|m| m.repo() == repo).map(|m| m.id.clone());
    let trimmed = name.trim_end_matches("-GGUF").trim_end_matches("-gguf");
    Ok(Resolved {
        url: format!("https://huggingface.co/{repo}"),
        suggested_id: slug(trimmed),
        suggested_title: trimmed.replace(['-', '_'], " "),
        repo,
        revision,
        license,
        base_model,
        gated,
        kind,
        servable,
        not_servable_reason: why_not,
        architecture: info["gguf"]["architecture"].as_str().map(str::to_string),
        downloads: info["downloads"].as_u64(),
        likes: info["likes"].as_u64(),
        pipeline: info["pipeline_tag"].as_str().map(str::to_string),
        tags: info["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
        gguf_total: info["gguf"]["total"].as_u64(),
        context_length: info["gguf"]["context_length"].as_u64(),
        summary: card_summary(&readme),
        recency: Recency { last_modified, created_at, age_days, verdict: verdict.into(), newer, notes },
        variants,
        mmproj,
        hosts: picks,
        in_catalog,
    })
}

#[derive(Debug, Deserialize)]
pub struct PinFile {
    pub path: String,
    /// The hash the owner reviewed; the pin is refused if the publisher's hash is different now.
    pub sha256: String,
}

#[derive(Debug, Deserialize)]
pub struct PinRequest {
    pub repo: String,
    pub revision: String,
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    pub files: Vec<PinFile>,
    #[serde(default)]
    pub memory_mb: Option<u64>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.as_bytes()[0].is_ascii_alphanumeric() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_'))
}

/// Builds and saves an owner-pinned catalog entry from the files the owner reviewed. Every hash is checked against the
/// publisher's listing at the reviewed commit again, so a page that changed after the review is refused.
pub async fn pin(endpoint: &str, req: PinRequest, data_dir: &Path) -> Result<CatalogModel, ResolveError> {
    let repo = parse_repo(&req.repo)?;
    if req.revision.len() != 40 || !req.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ResolveError::BadInput("the pin needs the full commit the page showed".into()));
    }
    if !valid_id(&req.id) {
        return Err(ResolveError::BadInput("the id may use lowercase letters, digits, dots, dashes and underscores".into()));
    }
    if !matches!(req.kind.as_str(), "text" | "embedding" | "speech" | "speech-diarize") {
        return Err(ResolveError::BadInput(format!("{} is not a kind Cogitator can serve", req.kind)));
    }
    if req.files.is_empty() || req.files.len() > 8 {
        return Err(ResolveError::BadInput("choose the weights file, and a projector if the model has one".into()));
    }
    let client = http();
    let info = get_json(&client, &format!("{endpoint}/api/models/{repo}/revision/{}", req.revision), &repo).await?;
    if info["sha"].as_str() != Some(req.revision.as_str()) {
        return Err(ResolveError::Changed("Hugging Face did not return the commit that was reviewed".into()));
    }
    let tree = get_json(&client, &format!("{endpoint}/api/models/{repo}/tree/{}?recursive=true", req.revision), "the file list").await?;
    let mut files = Vec::new();
    let mut weights = 0u64;
    let mut projector = 0u64;
    for f in &req.files {
        let item = tree
            .as_array()
            .and_then(|t| t.iter().find(|i| i["path"].as_str() == Some(f.path.as_str()) && i["type"].as_str() == Some("file")))
            .ok_or_else(|| ResolveError::NotFound(format!("{} is not in {repo} at that commit", f.path)))?;
        let oid = item["lfs"]["oid"].as_str().ok_or_else(|| ResolveError::Invalid(format!("{} has no publisher hash to pin", f.path)))?;
        if !oid.eq_ignore_ascii_case(&f.sha256) {
            return Err(ResolveError::Changed(format!("{} no longer has the hash that was reviewed; resolve the page again", f.path)));
        }
        let size = item["lfs"]["size"].as_u64().or_else(|| item["size"].as_u64()).unwrap_or(0);
        let is_proj = f.path.to_ascii_lowercase().contains("mmproj");
        if is_proj { projector += size } else { weights += size }
        files.push(CatalogFile { path: f.path.clone(), sha256: oid.to_ascii_lowercase(), size, role: if is_proj { "mmproj" } else { "model" }.into() });
    }
    if files.iter().filter(|f| f.role == "model").count() != 1 {
        return Err(ResolveError::BadInput("exactly one weights file is needed".into()));
    }
    let license = info["cardData"]["license"]
        .as_str()
        .map(str::to_string)
        .or_else(|| info["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|t| t.strip_prefix("license:")).map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let base = match &info["cardData"]["base_model"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.first().and_then(Value::as_str).unwrap_or(&repo).to_string(),
        _ => repo.clone(),
    };
    let owner = repo.split('/').next().unwrap_or("");
    let own_weights = base.split('/').next() == Some(owner);
    let day = today();
    let (y, m, d) = civil_from_days(day);
    let provenance = if own_weights {
        format!("Published by {owner} on Hugging Face. Added by the owner from the model page; the hashes are the publisher's, captured at commit {} on {y:04}-{m:02}-{d:02}.", &req.revision[..7])
    } else {
        format!(
            "Third-party files by {owner}, derived from {base}; the weights are not the original authors'. Added by the owner from the model page; the hashes are the publisher's, captured at commit {} on {y:04}-{m:02}-{d:02}.",
            &req.revision[..7]
        )
    };
    let title = req.title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| repo.rsplit('/').next().unwrap_or(&repo).to_string());
    let entry = CatalogModel {
        id: req.id,
        title,
        kind: req.kind.clone(),
        source: format!("hf:{repo}"),
        revision: req.revision,
        license,
        base,
        provenance,
        memory_mb: req.memory_mb.unwrap_or_else(|| estimate_mb(&req.kind, weights, projector)).min(1_000_000),
        origin: Some(format!("https://huggingface.co/{repo}")),
        dimension: None,
        query_prefix: String::new(),
        document_prefix: String::new(),
        files,
    };
    Catalog::add_local(data_dir, entry.clone())?;
    Ok(entry)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ternary_quants_are_named_and_ranked_low() {
        assert_eq!(parse_quant("Qwen3-Coder-30B-A3B-Instruct-UD-TQ1_0.gguf"), "UD-TQ1_0");
        assert!(quality("UD-TQ1_0") < 30);
        assert_eq!(parse_quant("model-Q2_K_L.gguf"), "Q2_K_L");
    }

    #[test]
    fn card_summaries_drop_links_and_bullets() {
        let readme = "- Fine-tune with our [Colab notebook](https://example.com/x)!

Qwen3 is a family of models. See the [docs](https://example.com) and [more](https://example.com/y) for details on use.
";
        let s = card_summary(readme).expect("a summary");
        assert!(!s.contains("]("), "{s}");
        assert!(s.starts_with("Qwen3 is a family"), "{s}");
        assert!(s.contains("See the docs and more for details"), "{s}");
    }

    #[test]
    fn parses_pasted_addresses() {
        assert_eq!(parse_repo("https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF").unwrap(), "unsloth/gemma-4-E2B-it-qat-GGUF");
        assert_eq!(parse_repo("huggingface.co/a/b/blob/main/x.gguf").unwrap(), "a/b");
        assert_eq!(parse_repo("hf:a/b?x=1").unwrap(), "a/b");
        assert_eq!(parse_repo("  a/b ").unwrap(), "a/b");
        assert!(parse_repo("huggingface.co/datasets/a").is_err());
        assert!(parse_repo("just-a-word").is_err());
        assert!(parse_repo("a/b c").is_err());
    }

    #[test]
    fn reads_quants_from_file_names() {
        assert_eq!(parse_quant("gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf"), "UD-Q4_K_XL");
        assert_eq!(parse_quant("Gemma-4-12B-uncensored-bf16.Q5_K_M.gguf"), "Q5_K_M");
        assert_eq!(parse_quant("parakeet-tdt-0.6b-v3-Q8_0.gguf"), "Q8_0");
        assert_eq!(parse_quant("nomic-embed-text-v1.5.f16.gguf"), "F16");
        assert_eq!(parse_quant("model-IQ4_XS.gguf"), "IQ4_XS");
        assert_eq!(parse_quant("weights.gguf"), "full");
        assert!(quality("Q8_0") > quality("Q4_K_M"));
        assert!(quality("UD-Q4_K_XL") > quality("Q4_K_M"));
        assert!(quality("BF16") > quality("Q8_0"));
    }

    #[test]
    fn finds_families_and_newer_siblings() {
        assert_eq!(family_of("gemma-4-E4B-it-qat-GGUF").unwrap(), ("gemma".into(), vec![4], vec!["e4b".into()]));
        assert_eq!(family_of("Qwen3-ASR-1.7B-gguf").unwrap().1, vec![3]);
        assert_eq!(family_of("Llama-3.1-8B-Instruct").unwrap().1, vec![3, 1]);
        assert_eq!(family_of("parakeet-tdt-0.6b-v3-gguf").unwrap().1, vec![3]);
        let listing = json!([
            {"id": "unsloth/gemma-4-E4B-it-qat-GGUF"},
            {"id": "unsloth/gemma-5-E4B-it-qat-GGUF", "lastModified": "2026-10-01T00:00:00.000Z"},
            {"id": "unsloth/gemma-5-12B-it-GGUF"},
            {"id": "unsloth/gemma-3-E4B-it-GGUF"},
            {"id": "unsloth/gemma-5-E4B-it"},
        ]);
        let n = newer_siblings("unsloth/gemma-4-E4B-it-qat-GGUF", &listing);
        assert_eq!(n.len(), 1, "same size, higher version, same format only: {n:?}");
        assert_eq!(n[0].repo, "unsloth/gemma-5-E4B-it-qat-GGUF");
    }

    #[test]
    fn quotes_card_notes_without_code_blocks() {
        let card = "---\nlicense: mit\n---\n# Model\nThis model is deprecated in favour of v2.\n```\nsuperseded = true\n```\nFine otherwise.";
        let n = superseded_notes(card);
        assert_eq!(n, vec!["This model is deprecated in favour of v2.".to_string()]);
        assert!(superseded_notes("A perfectly current model.").is_empty());
    }

    fn tree() -> Value {
        json!([
            {"type": "directory", "path": "MTP", "size": 0},
            {"type": "file", "path": "MTP/mtp-x-Q4_0.gguf", "lfs": {"oid": "aa", "size": 5}},
            {"type": "file", "path": "m-BF16.gguf", "lfs": {"oid": "b".repeat(64), "size": 9_000_000_000u64}},
            {"type": "file", "path": "m-Q8_0.gguf", "lfs": {"oid": "c".repeat(64), "size": 5_000_000_000u64}},
            {"type": "file", "path": "m-UD-Q4_K_XL.gguf", "lfs": {"oid": "d".repeat(64), "size": 2_600_000_000u64}},
            {"type": "file", "path": "m-Q2_K.gguf", "lfs": {"oid": "e".repeat(64), "size": 1_500_000_000u64}},
            {"type": "file", "path": "big-00001-of-00002.gguf", "lfs": {"oid": "f".repeat(64), "size": 5_000_000_000u64}},
            {"type": "file", "path": "big-00002-of-00002.gguf", "lfs": {"oid": "f".repeat(64), "size": 5_000_000_000u64}},
            {"type": "file", "path": "mmproj-BF16.gguf", "lfs": {"oid": "1".repeat(64), "size": 900_000_000u64}},
            {"type": "file", "path": "mmproj-F16.gguf", "lfs": {"oid": "2".repeat(64), "size": 890_000_000u64}},
            {"type": "file", "path": "README.md", "size": 10},
        ])
    }

    #[test]
    fn splits_variants_and_skips_drafters() {
        let (v, mm) = variants_of(&tree(), "text");
        assert_eq!(mm.unwrap().path, "mmproj-F16.gguf", "the half-precision projector is preferred");
        assert!(v.iter().all(|x| !x.path.starts_with("MTP")));
        let big = v.iter().find(|x| x.path == "big-00001-of-00002.gguf").unwrap();
        assert_eq!((big.shards, big.size), (2, 10_000_000_000));
        assert!(big.sha256.is_none());
        assert_eq!(v[0].quant, "BF16", "highest quality first");
    }

    #[test]
    fn picks_the_best_fit_per_machine_and_explains() {
        let (v, mm) = variants_of(&tree(), "text");
        let hosts = vec![
            HostBudget { name: "alpha".into(), up: true, budget_mb: 7000, free_mb: 2400, loaded: Some(vec![cogitator_core::ledger::Entry { id: "chat".into(), mb: 4600, priority: 1, last_used: 0, in_flight: 0, interactive_in_flight: 0, resident: false, warm: false, draining: false }]), ..Default::default() },
            HostBudget { name: "big".into(), up: true, budget_mb: 20000, free_mb: 20000, ..Default::default() },
            HostBudget { name: "tiny".into(), up: true, budget_mb: 1000, free_mb: 1000, ..Default::default() },
            HostBudget { name: "off".into(), up: false, budget_mb: 0, free_mb: 0, ..Default::default() },
        ];
        let p = pick_for_hosts(&v, &hosts, "text", mm.is_some());
        let alpha = p[0].pick.as_ref().unwrap();
        assert_eq!(alpha.quant, "UD-Q4_K_XL", "Q8_0 needs about 7073 MB with its projector and the 1.15x allowance, over 7000; UD-Q4 is the best that fits");
        assert!(!alpha.fits_now && alpha.reason.contains("loading it would unload chat"), "{}", alpha.reason);
        assert!(alpha.reason.contains("the next one up"), "{}", alpha.reason);
        assert_eq!(p[1].pick.as_ref().unwrap().quant, "BF16");
        assert!(p[1].pick.as_ref().unwrap().fits_now);
        assert!(p[2].pick.is_none() && p[2].note.as_ref().unwrap().contains("smallest"));
        assert!(p[3].pick.is_none() && p[3].note.as_ref().unwrap().contains("offline"));
    }

    #[test]
    fn picker_names_busy_automated_victims_only_for_interactive_callers() {
        use cogitator_core::keys::Class;
        use cogitator_core::ledger::Entry;
        let variants = vec![Variant { path: "model.gguf".into(), quant: "Q4_K_M".into(), size: 3000, sha256: Some("hash".into()), quality: 78, shards: 1, est_mb: 5000 }];
        let mut host = HostBudget { name: "local".into(), up: true, budget_mb: 7000, free_mb: 1000, loaded: Some(vec![
            Entry { id: "idle".into(), mb: 2000, priority: 1, last_used: 1, in_flight: 0, interactive_in_flight: 0, resident: false, warm: false, draining: false },
            Entry { id: "batch".into(), mb: 4000, priority: 0, last_used: 0, in_flight: 1, interactive_in_flight: 0, resident: false, warm: false, draining: false },
        ]), class: Class::Interactive, ..Default::default() };
        let picks = pick_for_hosts(&variants, &[host.clone()], "text", false);
        let pick = picks[0].pick.as_ref().unwrap();
        assert!(!pick.fits_now);
        assert!(pick.reason.contains("loading it would unload idle, batch (busy automated work)"), "{}", pick.reason);
        assert!(!pick.reason.contains("more than is free"));
        host.class = Class::Normal;
        let picks = pick_for_hosts(&variants, &[host.clone()], "text", false);
        assert!(picks[0].pick.as_ref().unwrap().reason.contains("must wait"));
        host.class = Class::Interactive;
        host.loaded.as_mut().unwrap()[1].interactive_in_flight = 1;
        let picks = pick_for_hosts(&variants, &[host], "text", false);
        assert!(picks[0].pick.as_ref().unwrap().reason.contains("must wait"));
    }

    #[test]
    fn classifies_what_it_can_serve() {
        let gguf = json!({"id": "a/b-GGUF", "tags": ["gguf"], "pipeline_tag": "text-generation", "gguf": {"architecture": "llama"}});
        assert_eq!(kind_of(&gguf), ("text".to_string(), true, None));
        let emb = json!({"tags": ["gguf"], "pipeline_tag": "feature-extraction", "gguf": {}});
        assert_eq!(kind_of(&emb).0, "embedding");
        let speech = json!({"library_name": "transcribe.cpp", "tags": ["gguf", "asr"], "pipeline_tag": "automatic-speech-recognition"});
        assert_eq!(kind_of(&speech), ("speech".to_string(), true, None));
        let plain = json!({"tags": ["transformers"], "pipeline_tag": "text-generation"});
        assert!(!kind_of(&plain).1);
        let tts = json!({"tags": ["gguf"], "pipeline_tag": "text-to-speech", "gguf": {}});
        assert!(!kind_of(&tts).1);
    }

    #[test]
    fn dates_round_trip() {
        let d = day_of("2026-07-17T12:36:37.000Z").unwrap();
        assert_eq!(civil_from_days(d), (2026, 7, 17));
        assert_eq!(day_of("1970-01-02T00:00:00Z"), Some(1));
        assert!(day_of("nonsense").is_none());
    }
}
