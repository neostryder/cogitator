//! The model browser's backend: live search over Hugging Face, and a per-model page that says which quant to run on which
//! machine and how much of it can sit on the GPU.
//!
//! Search asks Hugging Face for a page, then judges every result for this fleet: which format it is, whether Cogitator can
//! serve it (and if not, why), and a quick size estimate for the selected machine. The filters that Hugging Face cannot
//! express (compatibility, fit, size, age) run here, so the answer can hide what the owner cannot use and say how many it
//! hid. The detail page reuses the resolver for the repository facts and adds the real model shape, read from the first
//! 2 MiB of one GGUF file, so the memory figures use the model's own layer and head counts.

use crate::fit::{self, Assess, Candidate, CardFit, HostSpec, Recommendation, Tier};
use crate::gguf::{self, Dims};
use crate::resolver::{self, HostBudget, ResolveError, Resolved, Variant};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Hugging Face lets an anonymous client make 500 requests in five minutes; a page is reused for this long.
const PAGE_TTL: Duration = Duration::from_secs(60);
const DETAIL_TTL: Duration = Duration::from_secs(300);
/// Pages asked of Hugging Face for one answer when filters hide most of what comes back.
const MAX_PAGES: usize = 4;
const EXPANDS: [&str; 10] = ["downloads", "likes", "tags", "pipeline_tag", "library_name", "createdAt", "lastModified", "gated", "trendingScore", "safetensors"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Gguf,
    Mlx,
    Safetensors,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatFilter {
    All,
    /// Not ruled out by this fleet's hardware.
    Runs,
    /// Cogitator can install and serve it today.
    Installable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitFilter {
    Any,
    Gpu,
    GpuOrSplit,
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub q: String,
    pub format: Format,
    pub task: String,
    pub sort: String,
    pub limit: usize,
    pub cursor: Option<String>,
    pub compat: CompatFilter,
    pub fit: FitFilter,
    pub host: String,
    pub size_min: Option<f64>,
    pub size_max: Option<f64>,
    pub updated_days: Option<i64>,
    pub hide_gated: bool,
    pub ctx: u64,
}

impl SearchQuery {
    pub fn from_map(m: &HashMap<String, String>) -> Self {
        let get = |k: &str| m.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
        let num = |k: &str| get(k).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0);
        SearchQuery {
            q: get("q").unwrap_or("").chars().take(120).collect(),
            format: match get("format").unwrap_or("gguf") {
                "mlx" => Format::Mlx,
                "safetensors" => Format::Safetensors,
                "all" => Format::All,
                _ => Format::Gguf,
            },
            task: get("task").filter(|t| t.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')).unwrap_or("").to_string(),
            sort: get("sort").unwrap_or("trending").to_string(),
            limit: num("limit").map_or(30, |n| (n as usize).clamp(5, 60)),
            cursor: get("cursor").map(str::to_string),
            compat: match get("compat").unwrap_or("runs") {
                "all" => CompatFilter::All,
                "installable" => CompatFilter::Installable,
                _ => CompatFilter::Runs,
            },
            fit: match get("fit").unwrap_or("any") {
                "gpu" => FitFilter::Gpu,
                "split" => FitFilter::GpuOrSplit,
                _ => FitFilter::Any,
            },
            host: get("host").unwrap_or("").to_string(),
            size_min: num("size_min"),
            size_max: num("size_max"),
            updated_days: num("updated").map(|d| d as i64),
            hide_gated: matches!(get("hide_gated"), Some("1" | "true")),
            ctx: num("ctx").map_or(8192, |c| (c as u64).clamp(512, 1_048_576)),
        }
    }

    fn hf_sort(&self) -> Option<&'static str> {
        match self.sort.as_str() {
            "downloads" => Some("downloads"),
            "likes" => Some("likes"),
            "updated" => Some("lastModified"),
            "created" => Some("createdAt"),
            "relevance" => None,
            _ => Some("trendingScore"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Compat {
    /// `servable` (Cogitator can run it), `hardware` (this fleet's hardware can run it but Cogitator has no engine for it
    /// yet) or `incompatible`.
    pub level: &'static str,
    pub installable: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Card {
    pub repo: String,
    pub name: String,
    pub author: String,
    pub downloads: u64,
    pub likes: u64,
    pub trending: Option<u64>,
    pub created_at: Option<String>,
    pub last_modified: Option<String>,
    pub age_days: Option<i64>,
    pub pipeline: Option<String>,
    pub formats: Vec<&'static str>,
    pub params_b: Option<f64>,
    pub traits: Vec<&'static str>,
    pub gated: bool,
    pub license: Option<String>,
    pub quantized_from: Option<String>,
    pub compat: Compat,
    /// The estimate for the selected machine.
    pub fit: Option<CardFit>,
    /// The same estimate for every machine, in fleet order.
    pub fits: Vec<CardFit>,
}

#[derive(Debug, Serialize)]
pub struct SearchPage {
    pub items: Vec<Card>,
    pub next: Option<String>,
    /// Set when the search box held a model page address or `owner/name`.
    pub direct: Option<String>,
    /// Results that Hugging Face returned and the filters removed.
    pub hidden: usize,
    pub scanned: usize,
    pub host: String,
    pub ctx: u64,
    pub hosts: Vec<HostSpec>,
}

pub(crate) fn pick_host<'a>(hosts: &'a [HostSpec], name: &str) -> Option<&'a HostSpec> {
    hosts.iter().find(|h| h.name == name).or_else(|| hosts.iter().find(|h| h.this_machine)).or_else(|| hosts.first())
}

fn size_token(t: &str) -> Option<f64> {
    let t = match t.strip_prefix('e') {
        Some(rest) if rest.as_bytes().first().is_some_and(u8::is_ascii_digit) => rest,
        _ => t,
    };
    if t.len() < 2 || !t.is_char_boundary(t.len() - 1) {
        return None;
    }
    let (num, unit) = t.split_at(t.len() - 1);
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit() || b == b'.') || num.starts_with('.') || num.ends_with('.') {
        return None;
    }
    let v: f64 = num.parse().ok()?;
    match unit {
        "b" => Some(v),
        "m" => Some(v / 1000.0),
        _ => None,
    }
}

/// Billions of parameters named in a repository name: `27B`, `E4B`, `0.6b`, `270M`, `8x7B`. The largest figure wins, which
/// is the total for a mixture of experts (the `A3B` active count is not a size). `None` when the name gives none.
pub fn params_from_name(name: &str) -> Option<f64> {
    let lower = name.to_ascii_lowercase();
    let mut best: Option<f64> = None;
    for t in lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '.').filter(|t| !t.is_empty()) {
        let v = match t.split_once('x') {
            Some((n, rest)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => size_token(rest).map(|m| m * n.parse::<f64>().unwrap_or(1.0)),
            _ => size_token(t),
        };
        if let Some(v) = v.filter(|v| *v >= 0.05) {
            best = Some(best.map_or(v, |b: f64| b.max(v)));
        }
    }
    best
}

/// The bit width an MLX repository name states (`4bit`, `8bit`), else 4.
fn mlx_bits(name: &str) -> f64 {
    let lower = name.to_ascii_lowercase();
    for t in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if let Some(n) = t.strip_suffix("bit").and_then(|n| n.parse::<u32>().ok()).filter(|n| (2..=16).contains(n)) {
            return n as f64;
        }
    }
    4.0
}

fn is_moe_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '.').any(|t| {
        let active = t.strip_prefix('a').is_some_and(|r| size_token(r).is_some() && r.ends_with('b'));
        let experts = t.split_once('x').is_some_and(|(n, rest)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && size_token(rest).is_some());
        active || experts
    })
}

fn tags_of(item: &Value) -> Vec<&str> {
    item["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

fn formats_of(tags: &[&str], library: &str) -> Vec<&'static str> {
    let mut f = Vec::new();
    if tags.contains(&"gguf") || library == "gguf" {
        f.push("GGUF");
    }
    if tags.contains(&"mlx") || library == "mlx" {
        f.push("MLX");
    }
    if tags.contains(&"safetensors") {
        f.push("Safetensors");
    }
    f
}

fn compat_for(item: &Value, formats: &[&str], gated: bool, hosts: &[HostSpec]) -> Compat {
    let gate_note = "this repository is gated: it needs an accepted license and an account token that Cogitator does not hold";
    if formats.contains(&"GGUF") {
        let (_, servable, why) = resolver::kind_of(item);
        if !servable {
            return Compat { level: "incompatible", installable: false, reason: why.unwrap_or_else(|| "Cogitator cannot serve this kind of model".into()) };
        }
        if gated {
            return Compat { level: "servable", installable: false, reason: gate_note.into() };
        }
        return Compat { level: "servable", installable: true, reason: "GGUF. Cogitator serves it through llama.cpp.".into() };
    }
    if formats.contains(&"MLX") {
        let known: Vec<&HostSpec> = hosts.iter().filter(|h| h.platform_known).collect();
        let any_apple = hosts.iter().any(|h| h.apple_silicon() != Some(false));
        if known.len() == hosts.len() && !any_apple {
            return Compat { level: "incompatible", installable: false, reason: "MLX models run only on Apple silicon, and none of your machines has it.".into() };
        }
        return Compat {
            level: "hardware",
            installable: false,
            reason: "One of your machines has the Apple silicon that MLX needs, but Cogitator has no MLX engine yet and cannot serve this model today.".into(),
        };
    }
    let what = if formats.contains(&"Safetensors") { "Safetensors weights" } else { "weights in a format it does not read" };
    Compat { level: "incompatible", installable: false, reason: format!("This repository holds {what}, and Cogitator serves only GGUF files. Look for a GGUF build of the same model.") }
}

/// Builds a result card from one item of a Hugging Face model listing.
pub fn card_from(item: &Value, hosts: &[HostSpec], selected: &str, ctx: u64) -> Option<Card> {
    let repo = item["id"].as_str().or_else(|| item["modelId"].as_str())?.to_string();
    let (author, name) = repo.split_once('/').map(|(a, n)| (a.to_string(), n.to_string())).unwrap_or_else(|| (String::new(), repo.clone()));
    let tags = tags_of(item);
    let library = item["library_name"].as_str().unwrap_or("");
    let formats = formats_of(&tags, library);
    let pipeline = item["pipeline_tag"].as_str().map(str::to_string);
    let gated = !matches!(&item["gated"], Value::Bool(false) | Value::Null);
    let params_b = params_from_name(&name).or_else(|| item["safetensors"]["total"].as_u64().map(|t| t as f64 / 1e9)).filter(|p| *p > 0.0);
    let compat = compat_for(item, &formats, gated, hosts);

    let mut traits = Vec::new();
    if pipeline.as_deref() == Some("image-text-to-text") || tags.contains(&"multimodal") || tags.contains(&"vision") {
        traits.push("vision");
    }
    if tags.iter().any(|t| matches!(*t, "reasoning" | "thinking")) || name.to_ascii_lowercase().contains("thinking") {
        traits.push("reasoning");
    }
    if tags.iter().any(|t| matches!(*t, "tool-use" | "function-calling" | "tools")) {
        traits.push("tools");
    }
    if tags.contains(&"moe") || tags.contains(&"mixture-of-experts") || is_moe_name(&name) {
        traits.push("moe");
    }
    if tags.contains(&"code") || tags.contains(&"coding") || name.to_ascii_lowercase().contains("coder") {
        traits.push("code");
    }
    let license = tags.iter().find_map(|t| t.strip_prefix("license:")).map(str::to_string);
    let quantized_from = tags.iter().find_map(|t| t.strip_prefix("base_model:quantized:")).map(str::to_string);
    let last_modified = item["lastModified"].as_str().map(str::to_string);
    let age_days = last_modified.as_deref().and_then(resolver::day_of).map(|d| resolver::today() - d);

    let mut fits = Vec::new();
    if let Some(p) = params_b
        && compat.level != "incompatible"
    {
        for h in hosts {
            let bits = if formats.contains(&"GGUF") { None } else { Some(mlx_bits(&name)) };
            if bits.is_some() && h.apple_silicon() == Some(false) {
                continue;
            }
            fits.push(fit::card_fit(p, bits, ctx, h));
        }
    }
    let fit = pick_host(hosts, selected).and_then(|h| fits.iter().find(|f| f.host == h.name)).cloned();
    Some(Card {
        name,
        author,
        downloads: item["downloads"].as_u64().unwrap_or(0),
        likes: item["likes"].as_u64().unwrap_or(0),
        trending: item["trendingScore"].as_u64(),
        created_at: item["createdAt"].as_str().map(str::to_string),
        last_modified,
        age_days,
        pipeline,
        formats,
        params_b,
        traits,
        gated,
        license,
        quantized_from,
        compat,
        fit,
        fits,
        repo,
    })
}

fn keeps(card: &Card, q: &SearchQuery) -> bool {
    match q.compat {
        CompatFilter::All => {}
        CompatFilter::Runs if card.compat.level == "incompatible" => return false,
        CompatFilter::Installable if !card.compat.installable => return false,
        _ => {}
    }
    if q.hide_gated && card.gated {
        return false;
    }
    if let Some(days) = q.updated_days
        && card.age_days.is_none_or(|a| a > days)
    {
        return false;
    }
    if q.size_min.is_some() || q.size_max.is_some() {
        let Some(p) = card.params_b else { return false };
        if q.size_min.is_some_and(|m| p < m) || q.size_max.is_some_and(|m| p > m) {
            return false;
        }
    }
    match q.fit {
        FitFilter::Any => true,
        FitFilter::Gpu => card.fit.as_ref().is_some_and(|f| f.tier == Tier::Gpu),
        FitFilter::GpuOrSplit => card.fit.as_ref().is_some_and(|f| matches!(f.tier, Tier::Gpu | Tier::Split)),
    }
}

/// `cursor` of the `rel="next"` link in a Hugging Face `Link` header.
pub fn next_cursor(link: &str) -> Option<String> {
    let start = link.find('<')? + 1;
    let end = link[start..].find('>')? + start;
    let rel_next = link[end..].contains("rel=\"next\"");
    if !rel_next {
        return None;
    }
    let url = reqwest::Url::parse(&link[start..end]).ok()?;
    url.query_pairs().find(|(k, _)| k == "cursor").map(|(_, v)| v.into_owned())
}

#[derive(Debug, Serialize)]
pub struct VariantView {
    pub path: String,
    pub quant: String,
    pub size: u64,
    pub quality: u32,
    pub shards: u32,
    pub sha256: Option<String>,
    pub installable: bool,
    pub why_not: Option<String>,
    /// Weights, projector, attention cache at the chosen context and working buffers.
    pub need_mb: u64,
    /// What the ledger should reserve when it is pinned: zero for an embedder that runs on the CPU.
    pub reserve_mb: u64,
    #[serde(flatten)]
    pub fit: Assess,
    pub recommended: bool,
    pub best_gpu: bool,
    pub best_split: bool,
}

#[derive(Debug, Serialize)]
pub struct MachineView {
    pub host: String,
    pub up: bool,
    pub this_machine: bool,
    pub budget_mb: u64,
    pub recommended: Option<String>,
    pub recommended_tier: Option<Tier>,
    pub best_gpu: Option<String>,
    /// The longest context the recommended quant can hold fully on the GPU.
    pub max_ctx: Option<u64>,
    pub note: String,
}

#[derive(Debug, Serialize)]
pub struct DimsView {
    pub arch: String,
    pub layers: u32,
    pub context: u64,
    pub kv_heads: u32,
    pub experts: u32,
}

#[derive(Debug, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub resolved: Resolved,
    pub formats: Vec<&'static str>,
    pub compat: Compat,
    pub params_b: Option<f64>,
    pub dims: Option<DimsView>,
    /// The attention-cache figures come from the model's own header rather than a size-based guess.
    pub exact: bool,
    pub ctx: u64,
    pub ctx_options: Vec<u64>,
    pub host: String,
    pub machines: Vec<MachineView>,
    pub analysis: Vec<VariantView>,
    pub recommendation: Recommendation,
    /// GGUF builds of the same model, for a repository Cogitator cannot serve.
    pub builds: Vec<Card>,
}

struct Base {
    resolved: Resolved,
    dims: Option<Dims>,
    info: Value,
    builds: Vec<Value>,
}

/// One search answer: the raw model entries and the cursor for the next page.
type Page = (Vec<Value>, Option<String>);

pub struct Browser {
    client: reqwest::Client,
    pages: Mutex<HashMap<String, (Instant, Arc<Page>)>>,
    details: Mutex<HashMap<String, (Instant, Arc<Base>)>>,
}

impl Default for Browser {
    fn default() -> Self {
        Self::new()
    }
}

impl Browser {
    pub fn new() -> Self {
        Browser { client: resolver::http(), pages: Mutex::default(), details: Mutex::default() }
    }

    async fn list(&self, endpoint: &str, params: &[(&str, String)]) -> Result<Arc<(Vec<Value>, Option<String>)>, ResolveError> {
        let mut query: Vec<(String, String)> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        for e in EXPANDS {
            query.push(("expand".into(), e.into()));
        }
        let key = format!("{endpoint}?{}", query.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&"));
        if let Some((at, hit)) = self.pages.lock().unwrap().get(&key)
            && at.elapsed() < PAGE_TTL
        {
            return Ok(hit.clone());
        }
        let url = format!("{endpoint}/api/models");
        let url = reqwest::Url::parse_with_params(&url, &query).map_err(|e| ResolveError::BadInput(format!("that search cannot be sent: {e}")))?;
        let send = || self.client.get(url.clone()).send();
        let resp = match send().await {
            Ok(r) => r,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(400)).await;
                send().await.map_err(|e| ResolveError::Upstream(format!("cannot reach Hugging Face: {e}")))?
            }
        };
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(ResolveError::Upstream("Hugging Face is limiting how fast this machine may search; try again in a minute".into())),
            s => return Err(ResolveError::Upstream(format!("Hugging Face answered {s} for that search"))),
        }
        let next = resp.headers().get("link").and_then(|l| l.to_str().ok()).and_then(next_cursor);
        let items: Vec<Value> = resp.json().await.map_err(|e| ResolveError::Upstream(format!("unreadable search answer: {e}")))?;
        let page = Arc::new((items, next));
        let mut cache = self.pages.lock().unwrap();
        cache.retain(|_, (at, _)| at.elapsed() < PAGE_TTL);
        cache.insert(key, (Instant::now(), page.clone()));
        Ok(page)
    }

    /// One live-search answer: Hugging Face results, judged for this fleet and filtered.
    pub async fn search(&self, endpoint: &str, q: &SearchQuery, hosts: &[HostSpec]) -> Result<SearchPage, ResolveError> {
        let selected = pick_host(hosts, &q.host).map(|h| h.name.clone()).unwrap_or_default();
        let term = q.q.trim();
        let url_like = term.contains("://") || term.starts_with("hf:") || term.starts_with("huggingface.co/") || term.starts_with("hf.co/");
        let direct = (!term.contains(char::is_whitespace)).then(|| resolver::parse_repo(term).ok()).flatten().filter(|_| url_like || term.matches('/').count() == 1);
        let mut page = SearchPage { items: Vec::new(), next: None, direct: direct.clone(), hidden: 0, scanned: 0, host: selected.clone(), ctx: q.ctx, hosts: hosts.to_vec() };
        if direct.is_some() && url_like {
            return Ok(page);
        }
        let mut params: Vec<(&str, String)> = vec![("limit", (q.limit.max(20) * 2).min(100).to_string())];
        if !term.is_empty() {
            params.push(("search", term.to_string()));
        }
        match q.format {
            Format::Gguf => params.push(("filter", "gguf".into())),
            Format::Mlx => params.push(("filter", "mlx".into())),
            Format::Safetensors => params.push(("filter", "safetensors".into())),
            Format::All => {}
        }
        if !q.task.is_empty() {
            params.push(("pipeline_tag", q.task.clone()));
        }
        if let Some(sort) = q.hf_sort() {
            params.push(("sort", sort.into()));
            params.push(("direction", "-1".into()));
        }
        let mut cursor = q.cursor.clone();
        let mut seen: Vec<String> = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut p = params.clone();
            if let Some(c) = &cursor {
                p.push(("cursor", c.clone()));
            }
            let got = self.list(endpoint, &p).await?;
            page.scanned += got.0.len();
            for item in &got.0 {
                let Some(card) = card_from(item, hosts, &selected, q.ctx) else { continue };
                if seen.contains(&card.repo) {
                    continue;
                }
                seen.push(card.repo.clone());
                if keeps(&card, q) {
                    page.items.push(card);
                } else {
                    page.hidden += 1;
                }
            }
            cursor = got.1.clone();
            if cursor.is_none() || page.items.len() >= q.limit {
                break;
            }
        }
        page.next = cursor;
        Ok(page)
    }

    async fn base(&self, endpoint: &str, repo: &str, hosts: &[HostSpec], data_dir: &Path) -> Result<Arc<Base>, ResolveError> {
        if let Some((at, hit)) = self.details.lock().unwrap().get(repo)
            && at.elapsed() < DETAIL_TTL
        {
            return Ok(hit.clone());
        }
        let budgets: Vec<HostBudget> = hosts.iter().map(|h| HostBudget { name: h.name.clone(), up: h.up, budget_mb: h.budget_mb, free_mb: h.free_mb, ..Default::default() }).collect();
        let resolved = resolver::resolve(endpoint, repo, &budgets, data_dir).await?;
        let info = self.client.get(format!("{endpoint}/api/models/{}", resolved.repo)).send().await.ok();
        let info: Value = match info {
            Some(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
            _ => Value::Null,
        };
        let has_gguf = !resolved.variants.is_empty();
        let dims = if has_gguf {
            let smallest = resolved.variants.iter().filter(|v| v.shards == 1).min_by_key(|v| v.size);
            match smallest {
                Some(v) => self.read_dims(&format!("{endpoint}/{}/resolve/{}/{}", resolved.repo, resolved.revision, v.path)).await,
                None => None,
            }
        } else {
            None
        };
        let mut builds = Vec::new();
        if !has_gguf {
            let base = resolved.base_model.clone().unwrap_or_else(|| resolved.repo.clone());
            let mut query: Vec<(String, String)> = vec![
                ("filter".into(), format!("base_model:quantized:{base}")),
                ("filter".into(), "gguf".into()),
                ("sort".into(), "downloads".into()),
                ("direction".into(), "-1".into()),
                ("limit".into(), "12".into()),
            ];
            for e in EXPANDS {
                query.push(("expand".into(), e.into()));
            }
            let url = reqwest::Url::parse_with_params(&format!("{endpoint}/api/models"), &query).ok();
            if let Some(url) = url
                && let Ok(r) = self.client.get(url).send().await
                && r.status().is_success()
            {
                builds = r.json().await.unwrap_or_default();
            }
        }
        let base = Arc::new(Base { resolved, dims, info, builds });
        let mut cache = self.details.lock().unwrap();
        cache.retain(|_, (at, _)| at.elapsed() < DETAIL_TTL);
        cache.insert(repo.to_string(), (Instant::now(), base.clone()));
        Ok(base)
    }

    /// Reads the model's shape from the first 2 MiB of a file. A server that ignores the range header is cut off once
    /// enough has arrived, so the whole file is never downloaded.
    async fn read_dims(&self, url: &str) -> Option<Dims> {
        let mut resp = self.client.get(url).header("Range", format!("bytes=0-{}", gguf::PREFIX_BYTES - 1)).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let mut buf: Vec<u8> = Vec::new();
        while let Ok(Some(chunk)) = resp.chunk().await {
            buf.extend_from_slice(&chunk);
            if buf.len() >= gguf::PREFIX_BYTES {
                break;
            }
        }
        buf.truncate(gguf::PREFIX_BYTES);
        gguf::read_dims(&buf)
    }

    /// The model page: the repository's variants judged for the selected machine and context.
    pub async fn detail(&self, endpoint: &str, repo: &str, hosts: &[HostSpec], host: &str, ctx: u64, data_dir: &Path) -> Result<Detail, ResolveError> {
        let base = self.base(endpoint, repo, hosts, data_dir).await?;
        let selected = pick_host(hosts, host).cloned().ok_or_else(|| ResolveError::BadInput("there is no machine to judge this model for".into()))?;
        Ok(analyse(&base, hosts, &selected, ctx))
    }
}

fn billions_from_variant(v: &Variant) -> f64 {
    let bpw = match v.quant.trim_start_matches("UD-") {
        "F32" => 32.0,
        "BF16" | "F16" => 16.0,
        "Q8_0" => 8.5,
        "Q6_K" => 6.56,
        "Q5_K_M" | "Q5_K_S" | "Q5_0" | "Q5_1" => 5.7,
        "Q3_K_M" | "Q3_K_S" | "Q3_K_L" => 3.9,
        "Q2_K" => 3.35,
        _ => 4.9,
    };
    v.size as f64 * 8.0 / bpw / 1e9
}

fn analyse(base: &Base, hosts: &[HostSpec], selected: &HostSpec, ctx: u64) -> Detail {
    let r = &base.resolved;
    let info = if base.info.is_null() { serde_json::json!({"id": r.repo, "tags": r.tags, "pipeline_tag": r.pipeline}) } else { base.info.clone() };
    let tag_refs: Vec<&str> = r.tags.iter().map(String::as_str).collect();
    let library = info["library_name"].as_str().unwrap_or("");
    let formats = formats_of(&tag_refs, library);
    let compat = {
        let mut c = compat_for(&info, &formats, r.gated, hosts);
        if c.level == "servable" && !r.servable {
            c = Compat { level: "incompatible", installable: false, reason: r.not_servable_reason.clone().unwrap_or_else(|| c.reason.clone()) };
        }
        c
    };
    let name = r.repo.rsplit('/').next().unwrap_or(&r.repo);
    let params_b = params_from_name(name)
        .or_else(|| r.gguf_total.map(|t| t as f64 / 1e9))
        .or_else(|| info["safetensors"]["total"].as_u64().map(|t| t as f64 / 1e9))
        .or_else(|| r.variants.iter().filter(|v| v.shards == 1).max_by_key(|v| v.size).map(billions_from_variant))
        .filter(|p| *p > 0.0);
    let ceiling = base.dims.as_ref().map(|d| d.context).filter(|c| *c > 0).or(r.context_length).unwrap_or(131_072);
    let kv = |c: u64| match (&base.dims, params_b) {
        (Some(d), _) => d.kv_mb(c),
        (None, Some(p)) => fit::rough_kv_mb(p, c),
        (None, None) => 0,
    };
    let layers = base.dims.as_ref().map(|d| d.layers);
    let projector_mb = r.mmproj.as_ref().map_or(0, |m| m.size.div_ceil(1_000_000));
    let embedding = r.kind == "embedding";
    let speech = r.kind.starts_with("speech");

    let need_of = |v: &Variant| -> u64 {
        if speech {
            resolver::estimate_mb(&r.kind, v.size, 0)
        } else {
            v.size.div_ceil(1_000_000) + projector_mb + if embedding { 0 } else { kv(ctx) } + fit::COMPUTE_MB
        }
    };
    let candidates: Vec<Candidate> = r
        .variants
        .iter()
        .map(|v| Candidate { label: v.quant.clone(), quality: v.quality, installable: v.shards == 1 && v.sha256.is_some() })
        .collect();
    let judge = |host: &HostSpec| -> (Vec<(Candidate, Assess)>, Recommendation) {
        let items: Vec<(Candidate, Assess)> = r.variants.iter().zip(&candidates).map(|(v, c)| (c.clone(), fit::assess(need_of(v), layers, host))).collect();
        let rec = fit::recommend(&items, host);
        (items, rec)
    };
    let (items, recommendation) = judge(selected);
    let analysis: Vec<VariantView> = r
        .variants
        .iter()
        .zip(&items)
        .enumerate()
        .map(|(i, (v, (_, a)))| VariantView {
            path: v.path.clone(),
            quant: v.quant.clone(),
            size: v.size,
            quality: v.quality,
            shards: v.shards,
            sha256: v.sha256.clone(),
            installable: candidates[i].installable && r.servable,
            why_not: if v.shards > 1 {
                Some("This model is split across several files, which Cogitator cannot register yet.".into())
            } else if v.sha256.is_none() {
                Some("The publisher lists no hash for this file, so Cogitator cannot pin it.".into())
            } else if !r.servable {
                r.not_servable_reason.clone()
            } else {
                None
            },
            need_mb: a.need_mb,
            reserve_mb: if embedding { 0 } else { a.need_mb },
            fit: a.clone(),
            recommended: recommendation.recommended == Some(i),
            best_gpu: recommendation.best_gpu == Some(i),
            best_split: recommendation.best_split == Some(i),
        })
        .collect();

    let machines: Vec<MachineView> = hosts
        .iter()
        .map(|h| {
            let (its, rec) = judge(h);
            let rec_item = rec.recommended.map(|i| &its[i]);
            let max_ctx = rec_item.filter(|(_, a)| a.tier == Tier::Gpu).and_then(|(c, _)| {
                let v = r.variants.iter().find(|v| v.quant == c.label)?;
                fit::max_gpu_context(v.size.div_ceil(1_000_000) + projector_mb, h, ceiling, kv)
            });
            let note = if !h.up {
                "This machine is offline.".to_string()
            } else if h.budget_mb == 0 {
                "This machine's memory is not visible; it needs a manage key here.".to_string()
            } else {
                rec.reason.clone()
            };
            MachineView {
                host: h.name.clone(),
                up: h.up,
                this_machine: h.this_machine,
                budget_mb: h.budget_mb,
                recommended: rec.recommended.map(|i| its[i].0.label.clone()),
                recommended_tier: rec_item.map(|(_, a)| a.tier),
                best_gpu: rec.best_gpu.map(|i| its[i].0.label.clone()),
                max_ctx,
                note,
            }
        })
        .collect();

    let builds: Vec<Card> = base.builds.iter().filter_map(|b| card_from(b, hosts, &selected.name, ctx)).filter(|c| c.repo != r.repo).collect();
    let mut ctx_options: Vec<u64> = fit::CTX_OPTIONS.iter().copied().filter(|c| *c <= ceiling.max(fit::CTX_OPTIONS[0])).collect();
    if ceiling > *ctx_options.last().unwrap_or(&0) && ceiling <= 1_048_576 {
        ctx_options.push(ceiling);
    }
    Detail {
        resolved: r.clone(),
        formats,
        compat,
        params_b,
        dims: base.dims.as_ref().map(|d| DimsView { arch: d.arch.clone(), layers: d.layers, context: d.context, kv_heads: d.kv_heads, experts: d.experts }),
        exact: base.dims.is_some(),
        ctx,
        ctx_options,
        host: selected.name.clone(),
        machines,
        analysis,
        recommendation,
        builds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(name: &str, budget: u64, apple: bool, known: bool) -> HostSpec {
        HostSpec {
            name: name.into(),
            up: true,
            this_machine: name == "alpha",
            budget_mb: budget,
            free_mb: budget,
            ram_mb: 64_000,
            unified: apple,
            backend: if apple { "metal" } else { "cuda" }.into(),
            os: if apple { "macos" } else { "windows" }.into(),
            arch: if apple { "aarch64" } else { "x86_64" }.into(),
            gpu: None,
            platform_known: known,
            url: None,
        }
    }

    fn pc() -> Vec<HostSpec> {
        vec![host("alpha", 15_000, false, true)]
    }

    #[test]
    fn reads_sizes_from_names() {
        assert_eq!(params_from_name("gemma-4-E4B-it-qat-GGUF"), Some(4.0));
        assert_eq!(params_from_name("Qwen3-30B-A3B-Instruct-2507-GGUF"), Some(30.0));
        assert_eq!(params_from_name("Mixtral-8x7B-Instruct-v0.1-GGUF"), Some(56.0));
        assert_eq!(params_from_name("parakeet-tdt-0.6b-v3-gguf"), Some(0.6));
        assert_eq!(params_from_name("gemma-3-270m-it"), Some(0.27));
        assert_eq!(params_from_name("Llama-3.1-8B-Instruct-Q4_K_M"), Some(8.0));
        assert_eq!(params_from_name("some-model-GGUF"), None);
        assert_eq!(params_from_name("tiny-1M-context"), None, "a context marker is not a size");
        assert!(is_moe_name("Qwen3-30B-A3B") && is_moe_name("Mixtral-8x7B") && !is_moe_name("Llama-3.1-8B"));
        assert_eq!(mlx_bits("Qwen3-8B-8bit"), 8.0);
        assert_eq!(mlx_bits("Qwen3-8B-MLX"), 4.0);
    }

    fn item(id: &str, tags: &[&str], pipeline: &str) -> Value {
        json!({"id": id, "tags": tags, "pipeline_tag": pipeline, "downloads": 1200, "likes": 30, "lastModified": "2026-10-01T00:00:00.000Z", "gated": false})
    }

    #[test]
    fn mlx_is_ruled_out_on_a_pc_and_possible_on_a_mac() {
        let mlx = item("mlx-community/Qwen3-8B-4bit", &["mlx", "safetensors", "text-generation"], "text-generation");
        let on_pc = card_from(&mlx, &pc(), "alpha", 8192).unwrap();
        assert_eq!(on_pc.compat.level, "incompatible");
        assert!(on_pc.compat.reason.contains("Apple silicon") && on_pc.fit.is_none());
        let fleet = vec![host("alpha", 15_000, false, true), host("bravo", 11_000, true, true)];
        let c = card_from(&mlx, &fleet, "bravo", 8192).unwrap();
        assert_eq!(c.compat.level, "hardware");
        assert!(!c.compat.installable && c.compat.reason.contains("no MLX engine"));
        let fit = c.fit.expect("sized for the Mac");
        assert_eq!((fit.host.as_str(), fit.tier, fit.quant.as_str()), ("bravo", Tier::Gpu, "4-bit"));
        assert_eq!(c.fits.len(), 1, "the PC is skipped for MLX");
        let blind = vec![host("alpha", 15_000, false, true), host("peer", 0, false, false)];
        assert_eq!(card_from(&mlx, &blind, "alpha", 8192).unwrap().compat.level, "hardware", "a peer that has not said what it is is not ruled out");
    }

    #[test]
    fn gguf_is_servable_and_sized_for_each_machine() {
        let g = item("unsloth/Qwen3-8B-GGUF", &["gguf", "text-generation", "license:apache-2.0", "base_model:quantized:Qwen/Qwen3-8B", "reasoning"], "text-generation");
        let c = card_from(&g, &pc(), "alpha", 8192).unwrap();
        assert!(c.compat.installable && c.compat.level == "servable");
        assert_eq!((c.formats.clone(), c.params_b, c.license.as_deref(), c.quantized_from.as_deref()), (vec!["GGUF"], Some(8.0), Some("apache-2.0"), Some("Qwen/Qwen3-8B")));
        assert_eq!(c.traits, vec!["reasoning"]);
        let fit = c.fit.unwrap();
        assert_eq!((fit.tier, fit.quant.as_str()), (Tier::Gpu, "Q8_0"));
        let big = card_from(&item("x/Llama-70B-GGUF", &["gguf"], "text-generation"), &pc(), "alpha", 8192).unwrap();
        assert_eq!(big.fit.unwrap().tier, Tier::Split);
    }

    #[test]
    fn what_it_cannot_serve_says_why() {
        let tts = card_from(&item("a/voice-GGUF", &["gguf"], "text-to-speech"), &pc(), "alpha", 8192).unwrap();
        assert_eq!(tts.compat.level, "incompatible");
        let plain = card_from(&item("a/Qwen3-8B", &["safetensors", "transformers"], "text-generation"), &pc(), "alpha", 8192).unwrap();
        assert!(plain.compat.reason.contains("GGUF build"), "{}", plain.compat.reason);
        let mut gated = item("meta/Llama-8B-GGUF", &["gguf"], "text-generation");
        gated["gated"] = json!("manual");
        let g = card_from(&gated, &pc(), "alpha", 8192).unwrap();
        assert!(g.gated && g.compat.level == "servable" && !g.compat.installable && g.compat.reason.contains("gated"));
    }

    fn query(pairs: &[(&str, &str)]) -> SearchQuery {
        SearchQuery::from_map(&pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn filters_hide_what_the_owner_cannot_use() {
        let fleet = pc();
        let cards: Vec<Card> = [
            item("a/Qwen3-8B-GGUF", &["gguf"], "text-generation"),
            item("a/Llama-70B-GGUF", &["gguf"], "text-generation"),
            item("a/mystery-GGUF", &["gguf"], "text-generation"),
            item("m/Qwen3-8B-4bit", &["mlx"], "text-generation"),
        ]
        .iter()
        .map(|i| card_from(i, &fleet, "alpha", 8192).unwrap())
        .collect();
        let kept = |q: &SearchQuery| cards.iter().filter(|c| keeps(c, q)).map(|c| c.name.as_str()).collect::<Vec<_>>();
        assert_eq!(kept(&query(&[])), vec!["Qwen3-8B-GGUF", "Llama-70B-GGUF", "mystery-GGUF"], "the default hides the MLX build");
        assert_eq!(kept(&query(&[("compat", "all")])).len(), 4);
        assert_eq!(kept(&query(&[("fit", "gpu")])), vec!["Qwen3-8B-GGUF"]);
        assert_eq!(kept(&query(&[("fit", "split")])), vec!["Qwen3-8B-GGUF", "Llama-70B-GGUF"]);
        assert_eq!(kept(&query(&[("size_min", "30")])), vec!["Llama-70B-GGUF"], "an unknown size cannot satisfy a size filter");
        assert_eq!(kept(&query(&[("size_max", "10")])), vec!["Qwen3-8B-GGUF"]);
        assert!(kept(&query(&[("updated", "3")])).is_empty(), "everything here is older than three days");
        let q = query(&[("limit", "999"), ("ctx", "x"), ("format", "mlx"), ("sort", "downloads")]);
        assert_eq!((q.limit, q.ctx, q.format, q.hf_sort()), (60, 8192, Format::Mlx, Some("downloads")));
    }

    #[test]
    fn follows_the_next_link() {
        let link = "<https://huggingface.co/api/models?search=q&cursor=abc%3D%3D&limit=3>; rel=\"next\"";
        assert_eq!(next_cursor(link).as_deref(), Some("abc=="));
        assert_eq!(next_cursor("<https://x/y?cursor=1>; rel=\"prev\""), None);
        assert_eq!(next_cursor(""), None);
    }

    fn variant(quant: &str, mb: u64, shards: u32, hash: bool) -> Variant {
        Variant {
            path: format!("m-{quant}.gguf"),
            quant: quant.into(),
            size: mb * 1_000_000,
            sha256: hash.then(|| "a".repeat(64)),
            quality: resolver::quality(quant),
            shards,
            est_mb: resolver::estimate_mb("text", mb * 1_000_000, 0),
        }
    }

    fn base_of(variants: Vec<Variant>, dims: Option<Dims>) -> Base {
        let resolved = Resolved {
            repo: "a/Qwen3-8B-GGUF".into(),
            url: "https://huggingface.co/a/Qwen3-8B-GGUF".into(),
            revision: "0".repeat(40),
            license: "apache-2.0".into(),
            base_model: None,
            gated: false,
            kind: "text".into(),
            servable: true,
            not_servable_reason: None,
            architecture: None,
            downloads: None,
            likes: None,
            pipeline: Some("text-generation".into()),
            tags: vec!["gguf".into()],
            gguf_total: None,
            context_length: None,
            summary: None,
            recency: resolver::Recency { last_modified: None, created_at: None, age_days: None, verdict: "fresh".into(), newer: vec![], notes: vec![] },
            variants,
            mmproj: None,
            hosts: vec![],
            suggested_id: "qwen3-8b".into(),
            suggested_title: "Qwen3 8B".into(),
            in_catalog: None,
        };
        Base { resolved, dims, info: Value::Null, builds: vec![] }
    }

    #[test]
    fn the_detail_page_ranks_quants_for_the_machine() {
        // F16 16 GB, Q8_0 8.5 GB, Q6_K 6.6 GB, Q4_K_M 4.9 GB, a split file, and one without a hash.
        let variants = vec![variant("F16", 16_000, 1, true), variant("Q8_0", 8_500, 1, true), variant("Q6_K", 6_600, 1, true), variant("Q4_K_M", 4_900, 1, true), variant("Q5_K_M", 5_700, 2, true), variant("Q3_K_M", 3_900, 1, false)];
        let base = base_of(variants, None);
        let fleet = pc();
        let d = analyse(&base, &fleet, &fleet[0], 8192);
        assert!(!d.exact);
        let by = |q: &str| d.analysis.iter().find(|v| v.quant == q).unwrap();
        assert_eq!(by("Q8_0").fit.tier, Tier::Gpu);
        assert_eq!(by("F16").fit.tier, Tier::Split, "16 GB of weights cannot fit a 15 GB card");
        assert!(by("F16").fit.gpu_pct > 0 && by("F16").fit.gpu_pct < 100);
        assert!(by("Q5_K_M").why_not.as_deref().unwrap().contains("several files") && !by("Q5_K_M").installable);
        assert!(by("Q3_K_M").why_not.as_deref().unwrap().contains("no hash"));
        // Q8_0 is the top that fits, so Q6_K is the balanced pick and F16 the partly offloaded step up.
        assert!(by("Q6_K").recommended && by("Q8_0").best_gpu && by("F16").best_split, "{:?}", d.recommendation);
        assert_eq!(d.machines[0].recommended.as_deref(), Some("Q6_K"));
        assert!(d.machines[0].max_ctx.is_some_and(|c| c >= 8192));
        assert!(d.ctx_options.contains(&131_072));
    }

    #[test]
    fn a_real_header_makes_the_cache_exact() {
        let dims = Dims { arch: "llama".into(), layers: 32, context: 8192, embedding: 4096, heads: 32, kv_heads: 8, key_len: 128, value_len: 128, experts: 0, experts_used: 0, window: None, window_pattern: None, full_every: None };
        let base = base_of(vec![variant("Q4_K_M", 4_900, 1, true)], Some(dims));
        let fleet = pc();
        let d = analyse(&base, &fleet, &fleet[0], 8192);
        assert!(d.exact);
        // 4,900 MB of weights + 1,024 MB of cache for 8,192 tokens + 450 MB of buffers.
        assert_eq!(d.analysis[0].need_mb, 4_900 + 1_024 + 450);
        assert_eq!(d.analysis[0].fit.total_layers, Some(32));
        assert_eq!(d.ctx_options.last(), Some(&8192), "the header caps the context choices");
        let longer = analyse(&base, &fleet, &fleet[0], 32_768);
        assert_eq!(longer.analysis[0].need_mb, 4_900 + 4_096 + 450);
    }

    #[test]
    fn a_repo_with_no_gguf_offers_nothing_to_install() {
        let mut base = base_of(vec![], None);
        base.resolved.servable = false;
        base.resolved.tags = vec!["safetensors".into()];
        base.resolved.not_servable_reason = Some("this repository has no GGUF files".into());
        let fleet = pc();
        let d = analyse(&base, &fleet, &fleet[0], 8192);
        assert!(d.analysis.is_empty() && d.recommendation.recommended.is_none());
        assert_eq!(d.compat.level, "incompatible");
        assert!(d.recommendation.reason.contains("only single-file quants"));
    }
}
