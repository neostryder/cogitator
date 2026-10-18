//! Task ranks, shared lifetime counters, and locally curated picks.

use crate::fit::HostSpec;
use crate::gateway::AppState;
use crate::manager::Manager;
use crate::media_sizes::{self, Build, Host, Size};
use crate::sources::{SourceClient, SourceError, SourceStatus};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: u64 = 86400;

#[derive(Debug, Serialize)]
pub struct Task {
    pub id: &'static str,
    pub label: &'static str,
    pub blurb: &'static str,
    pub input: &'static [&'static str],
    pub output: &'static str,
    pub hf_pipeline_tags: &'static [&'static str],
    pub civitai_types: &'static [&'static str],
    pub runnable: bool,
}

pub const TASKS: &[Task] = &[
    Task { id: "make-picture", label: "Make a picture", blurb: "Write a description and get back a matching image.", input: &["text"], output: "image", hf_pipeline_tags: &["text-to-image"], civitai_types: &["Checkpoint"], runnable: true },
    Task { id: "edit-picture", label: "Edit a picture", blurb: "Start from a picture you already have and change it with words or a second image.", input: &["image", "text"], output: "image", hf_pipeline_tags: &["image-to-image"], civitai_types: &[], runnable: true },
    Task { id: "make-video", label: "Make a video", blurb: "Describe what should happen on screen to create a video.", input: &["text"], output: "video", hf_pipeline_tags: &["text-to-video"], civitai_types: &[], runnable: false },
    Task { id: "animate-picture", label: "Animate a picture", blurb: "Bring a still image to life as a moving scene.", input: &["image"], output: "video", hf_pipeline_tags: &["image-to-video"], civitai_types: &[], runnable: false },
    Task { id: "change-video", label: "Change a video", blurb: "Restyle footage you already have so it takes on a different look.", input: &["video"], output: "video", hf_pipeline_tags: &["video-to-video"], civitai_types: &[], runnable: false },
    Task { id: "speak-text", label: "Speak text", blurb: "Paste in some text and hear it read aloud.", input: &["text"], output: "audio", hf_pipeline_tags: &["text-to-speech"], civitai_types: &[], runnable: false },
    Task { id: "transcribe-speech", label: "Transcribe speech", blurb: "Get a written transcript of what is said in a recording.", input: &["audio"], output: "text", hf_pipeline_tags: &["automatic-speech-recognition"], civitai_types: &[], runnable: false },
    Task { id: "make-sound", label: "Make music and sounds", blurb: "You can describe music or a sound in plain words and get it as audio.", input: &["text"], output: "audio", hf_pipeline_tags: &["text-to-audio"], civitai_types: &[], runnable: false },
    Task { id: "clean-audio", label: "Clean up audio", blurb: "Clear up a noisy recording or give it a different sound.", input: &["audio"], output: "audio", hf_pipeline_tags: &["audio-to-audio"], civitai_types: &[], runnable: false },
    Task { id: "make-3d", label: "Make a 3D model", blurb: "Turn a description or an image into a 3D model.", input: &["text", "image"], output: "3D", hf_pipeline_tags: &["text-to-3d", "image-to-3d"], civitai_types: &[], runnable: false },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Also {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    pub source: String,
    pub id: String,
    pub url: String,
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    pub age_days: Option<u64>,
    pub week_rank: Option<usize>,
    pub month_rank: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folded {
    pub id: String,
    pub name: String,
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    pub relation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub source: String,
    pub name: String,
    pub maker: Option<String>,
    pub url: String,
    pub kind: String,
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    pub age_days: Option<u64>,
    pub week_rank: Option<usize>,
    pub month_rank: Option<usize>,
    pub thumbnail: Option<String>,
    pub size: Option<Size>,
    pub also: Vec<Also>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub base_model: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<Folded>,
    #[serde(skip)]
    activity_days: Option<u64>,
    #[serde(skip)]
    quantized_base: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TrendingResponse {
    pub task: String,
    pub window: String,
    pub items: Vec<Item>,
    pub host: Option<Host>,
    pub fetched_at: u64,
    pub sources: SourceStatus,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn string(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

fn leap(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn month_days(year: u64) -> [u64; 12] {
    [31, if leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
}

fn parse_day(value: &str) -> Option<u64> {
    if value.len() != 10 || value.as_bytes()[4] != b'-' || value.as_bytes()[7] != b'-' { return None }
    let year: u64 = value.get(..4)?.parse().ok()?;
    let month: usize = value.get(5..7)?.parse().ok()?;
    let day: u64 = value.get(8..10)?.parse().ok()?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 || day > month_days(year)[month - 1] { return None }
    Some((1970..year).map(|y| if leap(y) { 366 } else { 365 }).sum::<u64>() + month_days(year)[..month - 1].iter().sum::<u64>() + day - 1)
}

pub(crate) fn timestamp(value: &str) -> Option<u64> {
    let day = parse_day(value.get(..10)?)?;
    if value.get(10..11)? != "T" { return None }
    let hour: u64 = value.get(11..13)?.parse().ok()?;
    let minute: u64 = value.get(14..16)?.parse().ok()?;
    let second: u64 = value.get(17..19)?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 59 || value.get(13..14)? != ":" || value.get(16..17)? != ":" { return None }
    let tail = value.get(19..)?;
    let (fraction, offset) = if let Some(fraction) = tail.strip_suffix('Z') { (fraction, 0) } else {
        let at = tail.find(['+', '-'])?;
        let zone = tail.get(at..)?;
        let h: i64 = zone.get(1..3)?.parse().ok()?;
        let m: i64 = zone.get(4..6)?.parse().ok()?;
        if zone.len() != 6 || zone.get(3..4)? != ":" || h > 23 || m > 59 { return None }
        (tail.get(..at)?, (h * 3600 + m * 60) * if zone.starts_with('-') { -1 } else { 1 })
    };
    if !fraction.is_empty() && !fraction.strip_prefix('.').is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) { return None }
    u64::try_from((day * DAY + hour * 3600 + minute * 60 + second) as i64 - offset).ok()
}

fn age(value: Option<&str>, at: u64) -> Option<u64> {
    value.and_then(timestamp).map(|t| at.saturating_sub(t) / DAY)
}

fn huggingface(record: &Value, at: u64) -> Result<Item, SourceError> {
    let variant = crate::sources::normalize_huggingface(record, None, "")?;
    let relation = record["cardData"]["base_model_relation"].as_str();
    let carries_base = record["cardData"].get("base_model").is_some() || record.get("base_model").is_some() || variant.tags.iter().any(|t| t.starts_with("base_model:"));
    let derivative = variant.base.as_deref().is_some_and(|base| Some(base) != record["id"].as_str()) || record["base_model"].as_str().is_some_and(|base| Some(base) != record["id"].as_str()) || record["base_model"].as_array().is_some_and(|parents| parents.iter().filter_map(Value::as_str).any(|base| Some(base) != record["id"].as_str())) || relation.is_some_and(|r| ["finetune", "merge", "adapter", "quantized"].contains(&r)) || variant.tags.iter().any(|t| ["finetune", "merge", "adapter", "quantized"].iter().any(|r| t.starts_with(&format!("base_model:{r}:"))));
    let kind = if derivative { "finetune" } else if carries_base || relation == Some("base") { "base" } else { "other" };
    let tags: Vec<String> = record["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|tag| !["base_model:", "license:", "region:"].iter().any(|prefix| tag.starts_with(prefix)) && *tag != "endpoints_compatible").map(str::to_string).collect();
    let base_model = record["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|tag| tag.strip_prefix("base_model:").filter(|value| !value.is_empty()).map(str::to_string)).or_else(|| record["cardData"]["base_model"].as_str().map(str::to_string)).or_else(|| record["cardData"]["base_model"].as_array().and_then(|items| items.first()).and_then(Value::as_str).map(str::to_string));
    let license = string(&record["cardData"], "license").or_else(|| record["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|tag| tag.strip_prefix("license:").map(str::to_string)));
    let description = string(record, "description").map(|value| clean_description(&value)).filter(|value| !value.is_empty());
    Ok(Item { id: variant.id, source: "hf".into(), name: variant.name, maker: variant.maker, url: variant.url, kind: kind.into(), downloads: record["downloadsAllTime"].as_u64(), likes: variant.likes, age_days: age(record["createdAt"].as_str(), at), week_rank: None, month_rank: None, thumbnail: None, size: None, also: Vec::new(), tags, description, base_model, license, folded: Vec::new(), activity_days: age(record["lastModified"].as_str(), at), quantized_base: record["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|tag| tag.strip_prefix("base_model:quantized:").map(|base| format!("hf:{base}"))) })
}

fn clean_description(value: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for ch in value.chars() {
        match ch { '<' => { in_tag = true; text.push(' '); }, '>' => in_tag = false, _ if !in_tag => text.push(ch), _ => {} }
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 400 { return text }
    let prefix: String = text.chars().take(400).collect();
    prefix.rsplit_once(' ').map_or(String::new(), |(head, _)| head.to_string())
}

fn civitai(record: &Value, at: u64) -> Result<Item, SourceError> {
    let id = record["id"].as_u64().ok_or(SourceError::Data)?;
    let name = string(record, "name").ok_or(SourceError::Data)?;
    let newest = media_sizes::newest_version(record);
    let created = record["modelVersions"].as_array().into_iter().flatten().filter_map(|v| v["publishedAt"].as_str().and_then(timestamp)).min();
    let tags = record["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let description = string(record, "description").map(|value| clean_description(&value)).filter(|value| !value.is_empty());
    let base_model = newest.and_then(|version| string(version, "baseModel"));
    Ok(Item { id: format!("civitai:{id}"), source: "civitai".into(), name, maker: string(&record["creator"], "username"), url: format!("https://civitai.com/models/{id}"), kind: if record["type"].as_str() == Some("LORA") { "lora" } else { "other" }.into(), downloads: record["stats"]["downloadCount"].as_u64(), likes: record["stats"]["thumbsUpCount"].as_u64(), age_days: created.map(|t| at.saturating_sub(t) / DAY), week_rank: None, month_rank: None, thumbnail: newest.and_then(|v| v["images"].as_array()?.first()).and_then(|v| string(v, "url")), size: None, also: Vec::new(), tags, description, base_model, license: None, folded: Vec::new(), activity_days: record["modelVersions"].as_array().into_iter().flatten().filter_map(|version| version["publishedAt"].as_str().and_then(timestamp).or_else(|| version["createdAt"].as_str().and_then(timestamp))).max().map(|t| at.saturating_sub(t) / DAY), quantized_base: None })
}

fn rank_score(rank: Option<usize>) -> f64 {
    rank.map_or(0.0, |rank| 1.0 - (rank - 1) as f64 / 100.0)
}

fn match_key(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn ranked(items: Vec<Item>, window: &str, limit: usize) -> Vec<Item> {
    let mut candidates: Vec<_> = items.into_iter().filter(|item| match window {
        "rising" => item.month_rank.is_some() && item.age_days.is_some_and(|d| d > 30) && item.downloads.is_some_and(|n| n > 0),
        "new" => item.age_days.is_some_and(|d| d <= 30),
        _ => item.week_rank.is_some(),
    }).map(|item| {
        let score = match window {
            "rising" => rank_score(item.month_rank) / (item.downloads.unwrap() as f64).ln_1p(),
            "new" => 0.0,
            _ => rank_score(item.week_rank),
        };
        (item, score)
    }).collect();
    let compare = |a: &(Item, f64), b: &(Item, f64)| {
        if window == "new" { b.0.downloads.cmp(&a.0.downloads) } else { b.1.total_cmp(&a.1) }
    };
    candidates.sort_by(|a, b| compare(a, b).then_with(|| (a.0.source != "hf").cmp(&(b.0.source != "hf"))).then_with(|| a.0.id.cmp(&b.0.id)));
    let mut merged: Vec<(Item, f64)> = Vec::new();
    for (item, score) in candidates {
        let key = match_key(&item.name);
        let primary = merged.iter_mut().find(|(row, _)| key.len() >= 5 && row.source != item.source && row.also.is_empty() && match_key(&row.name) == key);
        if let Some((row, _)) = primary {
            row.also.push(Also { size_bytes: item.size.as_ref().map(|s| s.bytes), source: item.source, id: item.id, url: item.url, downloads: item.downloads, likes: item.likes, age_days: item.age_days, week_rank: item.week_rank, month_rank: item.month_rank });
        } else {
            merged.push((item, score));
        }
    }
    merged.sort_by(|a, b| compare(a, b).then_with(|| {
        if window == "now" { rank_score(b.0.month_rank).total_cmp(&rank_score(a.0.month_rank)) } else { std::cmp::Ordering::Equal }
    }).then_with(|| a.0.id.cmp(&b.0.id)));
    merged.into_iter().take(limit).map(|(item, _)| item).collect()
}

fn add_pool(items: &mut BTreeMap<String, Item>, rows: Vec<(Value, Vec<Build>)>, civ: bool, order: &str, at: u64, host: Option<&HostSpec>) {
    for (position, (record, builds)) in rows.into_iter().take(100).enumerate() {
        let Ok(mut item) = (if civ { civitai(&record, at) } else { huggingface(&record, at) }) else { continue };
        if civ { item.size = media_sizes::best(&builds, host); }
        let item = items.entry(item.id.clone()).or_insert(item);
        let rank = match order { "now" => &mut item.week_rank, "month" => &mut item.month_rank, _ => continue };
        *rank = Some(rank.map_or(position + 1, |old| old.min(position + 1)));
    }
}

async fn activity(client: &SourceClient, task: &Task, window: &str, limit: usize, host: Option<&HostSpec>) -> (Vec<Item>, SourceStatus) {
    let mut items = BTreeMap::new();
    let mut sources = SourceStatus { huggingface: "off".into(), civitai: "off".into() };
    let at = now();
    let orders: &[&str] = if window == "new" { &["now", "month", "new"] } else { &["now", "month"] };
    for (civ, tags) in [(false, task.hf_pipeline_tags), (true, task.civitai_types)] {
        if tags.is_empty() { continue }
        let mut answered = false;
        for tag in tags {
            for order in orders {
                if let Ok(rows) = client.trending_query(tag, civ, order, 100).await {
                    answered = true;
                    add_pool(&mut items, rows, civ, order, at, host);
                }
            }
        }
        let state = if answered { if civ { client.civitai_status() } else { "ok" } } else { "error" };
        if civ { sources.civitai = state.into(); } else { sources.huggingface = state.into(); }
    }
    let items = stream::iter(ranked(items.into_values().collect(), window, limit)).map(|mut item| async move {
        if item.source == "hf" {
            item.size = client.weight_builds(&item.id).await.ok().and_then(|builds| media_sizes::best(&builds, host));
        }
        item
    }).buffered(4).collect().await;
    (items, sources)
}

pub fn store_dir(manager: &Manager) -> PathBuf {
    manager.media_config().and_then(|m| m.store_dir.clone()).unwrap_or_else(|| manager.data_dir().join("media").join("models"))
}

async fn query(client: Option<&SourceClient>, task: &Task, window: &str, limit: usize, host: Option<&HostSpec>) -> TrendingResponse {
    let (items, sources) = if let Some(client) = client {
        activity(client, task, window, limit, host).await
    } else {
        (Vec::new(), SourceStatus { huggingface: if task.hf_pipeline_tags.is_empty() { "off" } else { "error" }.into(), civitai: if task.civitai_types.is_empty() { "off" } else { "error" }.into() })
    };
    TrendingResponse { task: task.id.into(), window: window.into(), items, host: media_sizes::host_summary(host), fetched_at: now(), sources }
}

#[derive(Debug, Serialize)]
struct SearchResponse {
    #[serde(flatten)]
    list: TrendingResponse,
    next_cursor: Option<String>,
    hidden: Hidden,
}

#[derive(Debug, Serialize)]
struct Hidden { floors: usize }

struct CatalogStream {
    civ: bool,
    tag: &'static str,
    order: &'static str,
    cursor: Option<String>,
    exhausted: bool,
}

struct CatalogPool {
    created: u64,
    touched: std::time::Instant,
    raw: BTreeMap<String, Item>,
    ordered: Vec<Item>,
    served: usize,
    streams: Vec<CatalogStream>,
    sources: SourceStatus,
    hidden: usize,
    fills: Vec<(usize, usize)>,
}

#[derive(Default)]
pub(crate) struct CatalogCache { pools: HashMap<String, CatalogPool> }

struct SearchOptions<'a> {
    sort: &'a str,
    floors: bool,
    fold: bool,
    cursor: Option<&'a str>,
}

struct SearchCursor<'a> {
    key: &'a str,
    offset: usize,
    fills: Vec<(usize, usize)>,
}

impl Default for SearchOptions<'_> {
    fn default() -> Self { Self { sort: "best", floors: true, fold: true, cursor: None } }
}

fn cursor_parts(cursor: &str) -> Option<SearchCursor<'_>> {
    let mut parts = cursor.splitn(3, '_');
    let (key, offset, fills) = (parts.next()?, parts.next()?, parts.next()?);
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) { return None }
    if offset.is_empty() || !offset.bytes().all(|b| b.is_ascii_digit()) { return None }
    let offset = offset.parse().ok()?;
    if offset > 1000 { return None }
    let fills: Vec<(usize, usize)> = serde_json::from_slice(&hex::decode(fills).ok()?).ok()?;
    if fills.is_empty() || fills.len() > 1001 || fills[0].0 != 0 || fills.iter().any(|(served, count)| *served > 1000 || *count == 0) || fills.windows(2).any(|pair| pair[0].0 >= pair[1].0) { return None }
    Some(SearchCursor { key, offset, fills })
}

fn search_key(task: &Task, query: &str, options: &SearchOptions<'_>, host: Option<&HostSpec>) -> String {
    hex::encode(Sha256::digest(format!("{:?}", (task.id, query, options.sort, options.floors, options.fold, host))))
}

fn best_score(item: &Item) -> f64 {
    let days = item.activity_days.or(item.age_days).unwrap_or(731) as f64;
    (item.downloads.unwrap_or(0) as f64).ln_1p() + 1.2 * (item.likes.unwrap_or(0) as f64).ln_1p() + 2.0 * (-days / 180.0).exp() - if days > 730.0 { 1.5 } else { 0.0 }
}

fn order_catalog(rows: &mut [Item], sort: &str) {
    rows.sort_by(|a, b| match sort {
        "downloads" => b.downloads.cmp(&a.downloads),
        "likes" => b.likes.cmp(&a.likes),
        "new" => a.age_days.unwrap_or(u64::MAX).cmp(&b.age_days.unwrap_or(u64::MAX)),
        _ => best_score(b).total_cmp(&best_score(a)).then_with(|| b.downloads.cmp(&a.downloads)),
    }.then_with(|| a.id.cmp(&b.id)));
}

fn prepare_catalog(pool: &mut CatalogPool, options: &SearchOptions<'_>, downloads: u64, likes: u64) {
    let served = &pool.ordered[..pool.served];
    let used: std::collections::BTreeSet<_> = served.iter().flat_map(|row| std::iter::once(row.id.clone()).chain(row.also.iter().map(|other| other.id.clone())).chain(row.folded.iter().map(|other| other.id.clone()))).collect();
    let mut rows: Vec<_> = pool.raw.values().filter(|row| !used.contains(&row.id)).cloned().collect();
    order_catalog(&mut rows, options.sort);
    let mut merged: Vec<Item> = served.to_vec();
    for item in rows {
        let key = match_key(&item.name);
        if let Some(row) = merged.iter_mut().find(|row| key.len() >= 5 && row.source != item.source && row.also.is_empty() && match_key(&row.name) == key) {
            row.also.push(Also { size_bytes: None, source: item.source, id: item.id, url: item.url, downloads: item.downloads, likes: item.likes, age_days: item.age_days, week_rank: None, month_rank: None });
        } else { merged.push(item); }
    }
    if options.fold {
        let parents: HashMap<_, _> = merged.iter().enumerate().flat_map(|(index, row)| std::iter::once((row.id.clone(), index)).chain(row.also.iter().map(move |other| (other.id.clone(), index)))).collect();
        let folds: Vec<_> = merged.iter().enumerate().filter_map(|(index, row)| {
            let parent = *parents.get(row.quantized_base.as_ref()?)?;
            (index >= pool.served && parent != index && merged[parent].quantized_base.is_none()).then_some((index, parent))
        }).collect();
        let mut removed = std::collections::BTreeSet::new();
        for (index, parent) in folds {
            let row = &merged[index];
            let folded = Folded { id: row.id.clone(), name: row.name.clone(), downloads: row.downloads, likes: row.likes, size: row.size.clone(), relation: "quantized".into() };
            merged[parent].folded.push(folded);
            removed.insert(index);
        }
        merged = merged.into_iter().enumerate().filter_map(|(index, row)| (!removed.contains(&index)).then_some(row)).collect();
    }
    pool.hidden = if options.floors { merged.iter().skip(pool.served).filter(|row| row.downloads.unwrap_or(0) < downloads && row.likes.unwrap_or(0) < likes).count() } else { 0 };
    if options.floors { merged.retain(|row| row.downloads.unwrap_or(0) >= downloads || row.likes.unwrap_or(0) >= likes); }
    let mut unserved = merged.split_off(pool.served);
    order_catalog(&mut unserved, options.sort);
    merged.extend(unserved);
    pool.ordered = merged;
}

async fn fill_catalog(client: &SourceClient, pool: &mut CatalogPool, query: &str, options: &SearchOptions<'_>) {
    for source in &mut pool.streams {
        if source.exhausted { continue }
        let result = client.search_page(source.tag, source.civ, query, source.order, source.cursor.as_deref()).await;
        let state = if source.civ { &mut pool.sources.civitai } else { &mut pool.sources.huggingface };
        match result {
            Ok((records, next)) => {
                *state = if source.civ { client.civitai_status() } else { "ok" }.into();
                source.exhausted = next.is_none() || next == source.cursor;
                source.cursor = next;
                for record in records {
                    if pool.raw.len() >= 1000 { break }
                    if let Ok(item) = if source.civ { civitai(&record, now()) } else { huggingface(&record, now()) } {
                        pool.raw.entry(item.id.clone()).or_insert(item);
                    }
                }
            },
            Err(_) => {
                if !["ok", "no-token"].contains(&state.as_str()) { *state = if client.backing_off(source.civ) { "backing_off" } else { "error" }.into(); }
                source.exhausted = true;
            },
        }
    }
    if pool.raw.len() >= 1000 { for source in &mut pool.streams { source.exhausted = true; } }
    if let Some((served, count)) = pool.fills.last_mut() && *served == pool.served { *count += 1; } else { pool.fills.push((pool.served, 1)); }
    prepare_catalog(pool, options, client.config.search_floor_downloads, client.config.search_floor_likes);
}

async fn catalog_page(client: Option<&SourceClient>, task: &Task, query: &str, limit: usize, host: Option<&HostSpec>, options: &SearchOptions<'_>) -> SearchResponse {
    let empty = || TrendingResponse { task: task.id.into(), window: "all".into(), items: Vec::new(), host: media_sizes::host_summary(host), fetched_at: now(), sources: SourceStatus { huggingface: if task.hf_pipeline_tags.is_empty() { "off" } else { "error" }.into(), civitai: if task.civitai_types.is_empty() { "off" } else { "error" }.into() } };
    let Some(client) = client else { return SearchResponse { list: empty(), next_cursor: None, hidden: Hidden { floors: 0 } } };
    let key = search_key(task, query, options, host);
    let cursor = options.cursor.and_then(cursor_parts);
    let offset = cursor.as_ref().map_or(0, |cursor| cursor.offset);
    let mut cache = client.search_pools.lock().await;
    let ttl = client.config.search_cache_ttl_secs.min(900);
    cache.pools.retain(|_, pool| now().saturating_sub(pool.created) < ttl);
    let rebuilding = !cache.pools.contains_key(&key);
    if !cache.pools.contains_key(&key) {
        if cache.pools.len() >= 16 && let Some(oldest) = cache.pools.iter().min_by_key(|(_, pool)| pool.touched).map(|(key, _)| key.clone()) { cache.pools.remove(&oldest); }
        let streams = [(false, task.hf_pipeline_tags), (true, task.civitai_types)].into_iter().flat_map(|(civ, tags)| tags.iter().flat_map(move |tag| ["downloads", "likes", "trending"].map(move |order| CatalogStream { civ, tag, order, cursor: None, exhausted: false }))).collect();
        cache.pools.insert(key.clone(), CatalogPool { created: now(), touched: std::time::Instant::now(), raw: BTreeMap::new(), ordered: Vec::new(), served: 0, streams, sources: SourceStatus { huggingface: "off".into(), civitai: "off".into() }, hidden: 0, fills: Vec::new() });
    }
    let pool = cache.pools.get_mut(&key).unwrap();
    pool.touched = std::time::Instant::now();
    if rebuilding && let Some(cursor) = cursor {
        for (served, count) in cursor.fills {
            pool.served = served.min(pool.ordered.len());
            for _ in 0..count {
                if pool.streams.iter().all(|source| source.exhausted) { break }
                fill_catalog(client, pool, query, options).await;
            }
        }
        pool.served = pool.served.max(offset.min(pool.ordered.len()));
    }
    while pool.ordered.len() < offset + limit && pool.streams.iter().any(|source| !source.exhausted) { fill_catalog(client, pool, query, options).await; }
    let end = (offset + limit).min(pool.ordered.len());
    let items = pool.ordered.get(offset..end).unwrap_or_default().to_vec();
    pool.served = pool.served.max(end);
    let next_cursor = (end < pool.ordered.len() || pool.streams.iter().any(|source| !source.exhausted)).then(|| format!("{key}_{end}_{}", hex::encode(serde_json::to_vec(&pool.fills).unwrap())));
    SearchResponse { list: TrendingResponse { items, sources: pool.sources.clone(), ..empty() }, next_cursor, hidden: Hidden { floors: pool.hidden } }
}

#[cfg(test)]
async fn catalog(client: Option<&SourceClient>, task: &Task, query: &str, limit: usize, host: Option<&HostSpec>) -> TrendingResponse {
    catalog_page(client, task, query, limit, host, &SearchOptions { sort: "downloads", floors: false, ..SearchOptions::default() }).await.list
}

#[derive(Debug, Serialize, Deserialize)]
struct Pick {
    id: String,
    why: String,
    machine_note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Alternative {
    id: String,
    why: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct TaskPicks {
    pick: Pick,
    alternatives: Vec<Alternative>,
    newest: Vec<Alternative>,
    license_note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Picks {
    version: u64,
    updated: Option<u64>,
    tasks: BTreeMap<String, TaskPicks>,
    #[serde(skip_serializing_if = "Option::is_none", skip_deserializing)]
    error: Option<String>,
}

fn valid_id(id: &str) -> bool {
    if let Some(repo) = id.strip_prefix("hf:") {
        crate::sources::normalize_huggingface(&json!({"id": repo}), None, "").is_ok()
    } else {
        id.strip_prefix("civitai:").is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0))
    }
}

async fn read_picks(store: &Path) -> Picks {
    let empty = |error| Picks { version: 1, updated: None, tasks: BTreeMap::new(), error };
    let bytes = match tokio::fs::read(store.join("picks.json")).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(None),
        Err(_) => return empty(Some("picks.json is unreadable or malformed".into())),
    };
    match serde_json::from_slice::<Picks>(&bytes) {
        Ok(picks) if picks.version == 1 && picks.tasks.iter().all(|(task, picks)| TASKS.iter().any(|t| t.id == task) && valid_id(&picks.pick.id) && picks.alternatives.iter().chain(&picks.newest).all(|p| valid_id(&p.id))) => picks,
        _ => empty(Some("picks.json is unreadable or malformed".into())),
    }
}

pub(crate) async fn tasks_route() -> Json<Value> {
    Json(json!({"tasks": TASKS, "fetched_at": now()}))
}

pub(crate) async fn trending_route(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> Response {
    let task = params.get("task").and_then(|id| TASKS.iter().find(|t| t.id == id));
    let window = params.get("window").map(String::as_str).unwrap_or("now");
    let limit = params.get("limit").map_or(Ok(12), |n| n.parse::<usize>());
    let (Some(task), Ok(limit @ 1..=50)) = (task, limit) else { return invalid_query() };
    if !["now", "rising", "new"].contains(&window) { return invalid_query() }
    let hosts = crate::gateway::host_specs(&state);
    let host = crate::browse::pick_host(&hosts, params.get("host").map_or("", String::as_str));
    Json(query(state.sources.as_deref(), task, window, limit, host).await).into_response()
}

fn search_params(params: &HashMap<String, String>) -> Option<(&'static Task, &str, usize)> {
    let task = params.get("task").and_then(|id| TASKS.iter().find(|t| t.id == id));
    let query = params.get("q").map(String::as_str).unwrap_or("");
    let limit = params.get("limit").map_or(Ok(50), |n| n.parse::<usize>());
    let (Some(task), Ok(limit @ 1..=50)) = (task, limit) else { return None };
    if query.chars().count() > 200 || !["best", "downloads", "likes", "new"].contains(&params.get("sort").map_or("best", String::as_str)) { return None }
    if ["floors", "fold"].iter().any(|key| params.get(*key).is_some_and(|value| !["0", "1"].contains(&value.as_str()))) { return None }
    if params.get("cursor").is_some_and(|value| cursor_parts(value).is_none()) { return None }
    Some((task, query, limit))
}

pub(crate) async fn search_route(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> Response {
    let Some((task, query, limit)) = search_params(&params) else { return invalid_query() };
    let hosts = crate::gateway::host_specs(&state);
    let host = crate::browse::pick_host(&hosts, params.get("host").map_or("", String::as_str));
    let options = SearchOptions { sort: params.get("sort").map_or("best", String::as_str), floors: params.get("floors").is_none_or(|value| value == "1"), fold: params.get("fold").is_none_or(|value| value == "1"), cursor: params.get("cursor").map(String::as_str) };
    if options.cursor.and_then(cursor_parts).is_some_and(|cursor| cursor.key != search_key(task, query, &options, host)) { return invalid_query() }
    Json(catalog_page(state.sources.as_deref(), task, query, limit, host, &options).await).into_response()
}

pub(crate) async fn sizes_route(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> Response {
    let ids: Vec<String> = params.get("ids").map_or("", String::as_str).split(',').map(str::to_string).collect();
    if !(1..=20).contains(&ids.len()) || !ids.iter().all(|id| valid_id(id)) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": {"message": "Send ids as 1 to 20 comma-separated ids: hf:owner/repo or civitai:<positive integer>.", "code": "source_error"}}))).into_response();
    }
    let hosts = crate::gateway::host_specs(&state);
    let host = crate::browse::pick_host(&hosts, params.get("host").map_or("", String::as_str));
    let client = state.sources.as_deref();
    let sizes: BTreeMap<_, _> = stream::iter(ids.into_iter().collect::<std::collections::BTreeSet<_>>()).map(|id: String| async move {
        let size = if let Some(client) = client {
            client.weight_builds(&id).await.ok().and_then(|builds| media_sizes::best(&builds, host))
        } else { None };
        (id, size)
    }).buffer_unordered(4).collect().await;
    Json(json!({"host": media_sizes::host_summary(host), "sizes": sizes, "fetched_at": now()})).into_response()
}

fn invalid_query() -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": {"message": "This trending query is invalid. It needs a listed task, a window (now, rising, or new), and a limit from 1 to 50.", "code": "source_error"}}))).into_response()
}

pub(crate) async fn picks_route(State(state): State<AppState>) -> impl IntoResponse {
    Json(read_picks(&store_dir(&state.manager)).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::OriginalUri;
    use axum::http::{HeaderMap, Uri};
    use axum::routing::get;
    use cogitator_core::config::SourceConfig;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    const HF: &str = include_str!("../tests/fixtures/trending-huggingface.sample.json");
    const CIV: &str = include_str!("../tests/fixtures/trending-civitai.sample.json");

    fn hf() -> Value { serde_json::from_str::<Value>(HF).unwrap()[0].clone() }
    fn civ() -> Value { serde_json::from_str::<Value>(CIV).unwrap()["items"][0].clone() }

    #[test]
    fn catalog_search_parameters_validate_task_query_and_limit() {
        let params = HashMap::from([("task".into(), "make-picture".into())]);
        assert_eq!(search_params(&params).unwrap().2, 50);
        assert!(search_params(&HashMap::from([("task".into(), "missing".into())])).is_none());
        assert!(search_params(&HashMap::from([("task".into(), "make-picture".into()), ("q".into(), "x".repeat(201))])).is_none());
        for limit in ["0", "51", "bad"] {
            assert!(search_params(&HashMap::from([("task".into(), "make-picture".into()), ("limit".into(), limit.into())])).is_none());
        }
        assert_eq!(search_params(&HashMap::from([("task".into(), "make-picture".into()), ("q".into(), "x".repeat(200)), ("limit".into(), "50".into())])).unwrap().2, 50);
    }

    #[test]
    fn recorded_normalizers_keep_search_fields_optional() {
        let hf_row = huggingface(&hf(), now()).unwrap();
        assert!(hf_row.tags.contains(&"text-to-image".to_string()));
        assert_eq!(hf_row.base_model.as_deref(), Some("Qwen/Qwen-Image-2.1"));
        assert_eq!(hf_row.license.as_deref(), Some("apache-2.0"));
        assert!(hf_row.description.is_none());
        let mut hf_prose = hf();
        hf_prose["description"] = json!("<p>One paragraph.</p><p>Another paragraph.</p>");
        assert_eq!(huggingface(&hf_prose, now()).unwrap().description.as_deref(), Some("One paragraph. Another paragraph."));
        let hf_empty = huggingface(&json!({"id": "owner/empty"}), now()).unwrap();
        assert!(hf_empty.tags.is_empty() && hf_empty.description.is_none() && hf_empty.base_model.is_none() && hf_empty.license.is_none());

        let civ_row = civitai(&civ(), now()).unwrap();
        assert_eq!(civ_row.tags, vec!["anime", "portrait"]);
        assert_eq!(civ_row.description.as_deref(), Some("A recorded sample model description."));
        assert_eq!(civ_row.base_model.as_deref(), Some("Flux.1 D"));
        let civ_empty = civitai(&json!({"id": 1, "name": "Empty"}), now()).unwrap();
        assert!(civ_empty.tags.is_empty() && civ_empty.description.is_none() && civ_empty.base_model.is_none() && civ_empty.license.is_none());
        assert_eq!(clean_description("<p>two words</p>"), "two words");
        assert_eq!(clean_description("<p>two</p><p>words</p>"), "two words");
        assert!(clean_description(&"word ".repeat(100)).chars().count() <= 400);
    }

    #[test]
    fn task_table_matches_the_shared_contract() {
        let expected = [
            ("make-picture", "Make a picture", vec!["text"], "image", vec!["text-to-image"], vec!["Checkpoint"], true),
            ("edit-picture", "Edit a picture", vec!["image", "text"], "image", vec!["image-to-image"], vec![], true),
            ("make-video", "Make a video", vec!["text"], "video", vec!["text-to-video"], vec![], false),
            ("animate-picture", "Animate a picture", vec!["image"], "video", vec!["image-to-video"], vec![], false),
            ("change-video", "Change a video", vec!["video"], "video", vec!["video-to-video"], vec![], false),
            ("speak-text", "Speak text", vec!["text"], "audio", vec!["text-to-speech"], vec![], false),
            ("transcribe-speech", "Transcribe speech", vec!["audio"], "text", vec!["automatic-speech-recognition"], vec![], false),
            ("make-sound", "Make music and sounds", vec!["text"], "audio", vec!["text-to-audio"], vec![], false),
            ("clean-audio", "Clean up audio", vec!["audio"], "audio", vec!["audio-to-audio"], vec![], false),
            ("make-3d", "Make a 3D model", vec!["text", "image"], "3D", vec!["text-to-3d", "image-to-3d"], vec![], false),
        ];
        assert_eq!(TASKS.len(), 10);
        assert_eq!(TASKS.iter().map(|t| t.id).collect::<BTreeSet<_>>().len(), 10);
        for (task, (id, label, input, output, tags, types, runnable)) in TASKS.iter().zip(expected) {
            assert_eq!((task.id, task.label, task.input, task.output, task.hf_pipeline_tags, task.civitai_types, task.runnable), (id, label, input.as_slice(), output, tags.as_slice(), types.as_slice(), runnable));
            assert!(task.blurb.is_ascii() && task.blurb.ends_with('.'));
        }
    }

    #[test]
    fn recorded_payloads_keep_shared_lifetime_counts_and_earliest_release() {
        let at = timestamp("2026-10-17T00:00:00Z").unwrap();
        let row = huggingface(&hf(), at).unwrap();
        assert_eq!(row.id, "hf:abenzerps/Qwen-Image-2.1-Uncensored-Quantized");
        assert_eq!(row.source, "hf");
        assert_eq!(row.kind, "finetune");
        assert_eq!(row.maker.as_deref(), Some("abenzerps"));
        assert_eq!(row.downloads, Some(2571722));
        assert_eq!(row.likes, Some(4494));
        assert_eq!(row.age_days, Some(26));
        let mut record = hf();
        record["downloads"] = json!(7);
        assert_eq!(huggingface(&record, at).unwrap().downloads, row.downloads);
        let mut record = civ();
        record["modelVersions"].as_array_mut().unwrap().reverse();
        let row = civitai(&record, at).unwrap();
        assert_eq!(row.id, "civitai:934764");
        assert_eq!(row.url, "https://civitai.com/models/934764");
        assert_eq!(row.downloads, Some(253413));
        assert_eq!(row.likes, Some(11751));
        assert_eq!(row.age_days, Some(33));
        assert_eq!((row.week_rank, row.month_rank), (None, None));
        assert!(row.also.is_empty());
        assert!(row.thumbnail.as_ref().unwrap().ends_with("143880250.jpeg"));
        record["type"] = json!("LORA");
        assert_eq!(civitai(&record, at).unwrap().kind, "lora");
        for row in [huggingface(&json!({"id": "owner/unknown"}), at).unwrap(), civitai(&json!({"id": 1, "name": "unknown"}), at).unwrap()] {
            assert_eq!((row.downloads, row.likes, row.age_days), (None, None, None));
        }
        assert!(huggingface(&json!({"id": "../bad"}), at).is_err());
        assert!(civitai(&json!({"name": "missing id"}), at).is_err());
        for (record, kind) in [(json!({"id": "owner/base", "cardData": {"base_model": []}}), "base"), (json!({"id": "owner/unknown"}), "other"), (json!({"id": "owner/model", "tags": ["base_model:finetune:owner/base"]}), "finetune"), (json!({"id": "owner/base", "cardData": {"base_model": "owner/base"}}), "base")] {
            assert_eq!(huggingface(&record, at).unwrap().kind, kind);
        }
        let value = serde_json::to_value(row).unwrap();
        assert_eq!(value.as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(), ["id", "source", "name", "maker", "url", "kind", "downloads", "likes", "age_days", "week_rank", "month_rank", "thumbnail", "size", "also", "tags", "description", "base_model", "license"].into_iter().collect());
    }

    fn item(id: &str, week: Option<usize>, month: Option<usize>, days: Option<u64>, downloads: Option<u64>) -> Item {
        let mut item = huggingface(&json!({"id": format!("owner/{id}")}), now()).unwrap();
        item.week_rank = week;
        item.month_rank = month;
        item.age_days = days;
        item.downloads = downloads;
        item
    }

    fn pool(rows: Vec<Value>) -> Vec<(Value, Vec<Build>)> { rows.into_iter().map(|r| { let builds = media_sizes::civitai(&r); (r, builds) }).collect() }

    fn ids(items: &[Item]) -> Vec<&str> { items.iter().map(|row| row.id.as_str()).collect() }

    #[test]
    fn ranks_use_best_positions_across_pools_and_stop_at_one_hundred() {
        let mut items = BTreeMap::new();
        let rows: Vec<_> = (0..101).map(|n| json!({"id": format!("owner/model{n}")})).collect();
        add_pool(&mut items, pool(rows.clone()), false, "now", now(), None);
        add_pool(&mut items, pool(vec![rows[40].clone(), rows[0].clone()]), false, "now", now(), None);
        add_pool(&mut items, pool(vec![rows[40].clone(), rows[100].clone()]), false, "month", now(), None);
        assert_eq!(items.len(), 101);
        assert_eq!((items["hf:owner/model40"].week_rank, items["hf:owner/model40"].month_rank), (Some(1), Some(1)));
        assert_eq!((items["hf:owner/model0"].week_rank, items["hf:owner/model0"].month_rank), (Some(1), None));
        assert_eq!((items["hf:owner/model100"].week_rank, items["hf:owner/model100"].month_rank), (None, Some(2)));
        add_pool(&mut items, pool(vec![civ(), civ()]), true, "month", now(), None);
        add_pool(&mut items, pool(vec![civ()]), true, "now", now(), None);
        assert_eq!((items["civitai:934764"].week_rank, items["civitai:934764"].month_rank), (Some(1), Some(1)));
        assert_eq!(rank_score(None), 0.0);
        assert_eq!(rank_score(Some(1)), 1.0);
        assert_eq!(rank_score(Some(50)), 0.51);
        assert!((rank_score(Some(100)) - 0.01).abs() < 1e-12);
    }

    #[test]
    fn now_orders_sources_by_week_then_month_then_id() {
        let mut civ = civitai(&civ(), now()).unwrap();
        civ.week_rank = Some(1);
        civ.month_rank = Some(2);
        let rows = vec![item("z", Some(1), Some(2), None, None), item("a", Some(1), Some(1), None, None), item("b", Some(2), Some(1), None, None), item("missing", None, Some(1), None, None), civ];
        let result = ranked(rows.clone(), "now", 50);
        assert_eq!(ids(&result), ["hf:owner/a", "civitai:934764", "hf:owner/z", "hf:owner/b"]);
        assert_eq!(ranked(rows, "now", 1).len(), 1);
    }

    #[test]
    fn rising_excludes_young_unknown_and_zero_totals_and_rewards_modest_totals() {
        let rows = vec![item("giant", Some(1), Some(1), Some(900), Some(100000000)), item("modest", None, Some(1), Some(31), Some(1000)), item("young", Some(1), Some(1), Some(30), Some(1)), item("unknown-age", Some(1), Some(1), None, Some(1)), item("unknown-total", Some(1), Some(1), Some(31), None), item("zero", Some(1), Some(1), Some(31), Some(0)), item("week-only", Some(1), None, Some(31), Some(1))];
        assert_eq!(ids(&ranked(rows, "rising", 50)), ["hf:owner/modest", "hf:owner/giant"]);
    }

    #[test]
    fn new_keeps_the_thirtieth_day_and_orders_exact_counts_with_nulls_last() {
        let rows = vec![item("old", Some(1), Some(1), Some(31), Some(u64::MAX)), item("unknown-age", Some(1), Some(1), None, Some(u64::MAX)), item("a", None, None, Some(30), Some(9007199254740992)), item("b", None, None, Some(0), Some(9007199254740993)), item("c", Some(1), None, Some(1), None), item("d", Some(1), None, Some(1), None)];
        assert_eq!(ids(&ranked(rows, "new", 50)), ["hf:owner/b", "hf:owner/a", "hf:owner/c", "hf:owner/d"]);
    }

    #[test]
    fn exact_names_merge_once_across_sources_after_member_filters() {
        let mut hf = item("shared", Some(20), Some(1), Some(31), Some(100));
        hf.name = "Shared Model-2".into();
        let mut civ = civitai(&civ(), now()).unwrap();
        civ.name = "SHARED_model 2".into();
        civ.week_rank = Some(1);
        civ.month_rank = Some(3);
        civ.age_days = Some(31);
        let other = item("other", Some(2), Some(1), Some(31), Some(100));
        let rows = ranked(vec![hf.clone(), civ.clone(), other], "now", 50);
        assert_eq!(ids(&rows), ["civitai:934764", "hf:owner/other"]);
        assert_eq!(rows[0].name, civ.name);
        assert_eq!(rows[0].downloads, civ.downloads);
        let also = &rows[0].also[0];
        assert_eq!((&also.source, &also.id, &also.url, also.downloads, also.likes, also.age_days, also.week_rank, also.month_rank), (&hf.source, &hf.id, &hf.url, hf.downloads, hf.likes, hf.age_days, hf.week_rank, hf.month_rank));
        assert_eq!(serde_json::to_value(also).unwrap().as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(), ["source", "id", "url", "downloads", "likes", "age_days", "week_rank", "month_rank"].into_iter().collect());
        hf.week_rank = Some(1);
        assert_eq!(ranked(vec![civ.clone(), hf.clone()], "now", 50)[0].source, "hf");
        let mut duplicate = hf.clone();
        duplicate.id = "hf:second/shared".into();
        let rows = ranked(vec![hf.clone(), civ.clone(), duplicate.clone()], "now", 50);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.iter().map(|row| row.also.len()).sum::<usize>(), 1);
        assert_eq!(ranked(vec![hf.clone(), duplicate], "now", 50).len(), 2);
        civ.age_days = Some(30);
        let rows = ranked(vec![hf.clone(), civ.clone()], "rising", 50);
        assert_eq!(ids(&rows), [hf.id.as_str()]);
        assert!(rows[0].also.is_empty());
        for name in ["AB-12", "\u{00e9}\u{4e2d}AB12"] {
            hf.name = name.into();
            civ.name = name.into();
            assert_eq!(ranked(vec![hf.clone(), civ.clone()], "now", 50).len(), 2);
        }
        assert_eq!(match_key("\u{00c9} Model_123!"), "model123");
        hf.name = "shared model".into();
        civ.name = hf.name.clone();
        hf.age_days = Some(1);
        civ.age_days = Some(1);
        hf.downloads = Some(9007199254740992);
        civ.downloads = Some(9007199254740993);
        assert_eq!(ranked(vec![hf, civ], "new", 50)[0].source, "civitai");
    }

    #[test]
    fn timestamps_keep_offsets_and_reject_invalid_dates() {
        assert!(parse_day("2100-02-29").is_none());
        assert!(parse_day("2000-02-29").is_some());
        assert_eq!(timestamp("2026-10-17T00:00:00Z"), timestamp("2026-10-16T17:00:00-07:00"));
        assert_eq!(timestamp("2026-10-17T00:00:00.123Z"), timestamp("2026-10-17T00:00:00Z"));
        assert!(timestamp("2026-10-17T00:00:00garbageZ").is_none());
        assert!(timestamp("2026-10-17T25:00:00Z").is_none());
    }

    #[tokio::test]
    async fn picks_absent_valid_unknown_fields_and_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let empty = read_picks(dir.path()).await;
        assert!(empty.tasks.is_empty() && empty.error.is_none());
        let path = dir.path().join("picks.json");
        tokio::fs::write(&path, include_bytes!("../data/picks.example.json")).await.unwrap();
        let valid = read_picks(dir.path()).await;
        assert_eq!(valid.tasks["make-picture"].pick.id, "hf:example/image-model");
        assert!(serde_json::to_value(&valid).unwrap().get("note").is_none());
        for bytes in ["{", "{}", r#"{"version":2,"tasks":{}}"#, r#"{"version":1,"tasks":{"bad":{}}}"#] {
            tokio::fs::write(&path, bytes).await.unwrap();
            let invalid = read_picks(dir.path()).await;
            assert!(invalid.tasks.is_empty());
            assert_eq!(invalid.error.as_deref(), Some("picks.json is unreadable or malformed"));
        }
        for id in ["civitai:42", "hf:owner/model"] { assert!(valid_id(id)); }
        for id in ["civitai:42:101", "civitai:0", "hf:../bad", "https://example.com"] { assert!(!valid_id(id)); }
    }

    type MockPage = (Vec<Value>, Option<String>);

    #[derive(Default)]
    struct Mock {
        calls: Mutex<Vec<(Uri, bool)>>,
        fail_hf: AtomicBool,
        fail_civ: AtomicBool,
        backoff_hf: AtomicBool,
        fail_details: AtomicBool,
        backoff_details: AtomicBool,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
        pools: Mutex<BTreeMap<String, Vec<Value>>>,
        pages: Mutex<BTreeMap<String, MockPage>>,
    }

    async fn mock_source(State(mock): State<Arc<Mock>>, OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Response {
        mock.calls.lock().unwrap().push((uri.clone(), headers.contains_key("authorization")));
        if uri.path().starts_with("/api/models/") || uri.path().starts_with("/api/v1/models/") {
            let active = mock.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            mock.max_in_flight.fetch_max(active, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            mock.in_flight.fetch_sub(1, Ordering::SeqCst);
            if mock.backoff_details.load(Ordering::Relaxed) { return (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "60")]).into_response() }
            if mock.fail_details.load(Ordering::Relaxed) { return StatusCode::INTERNAL_SERVER_ERROR.into_response() }
            return Json(if uri.path().starts_with("/api/models/") {
                let mut record: Value = serde_json::from_str(include_str!("../tests/fixtures/media-size-gguf.sample.json")).unwrap();
                record["id"] = json!(uri.path().strip_prefix("/api/models/").unwrap());
                record
            } else { serde_json::from_str(include_str!("../tests/fixtures/media-size-civitai.sample.json")).unwrap() }).into_response();
        }
        let civitai = uri.path() == "/api/v1/models";
        if !["/api/models", "/api/v1/models"].contains(&uri.path()) { return StatusCode::NOT_FOUND.into_response() }
        if !civitai && mock.backoff_hf.load(Ordering::Relaxed) {
            return (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "60")]).into_response();
        }
        if if civitai { mock.fail_civ.load(Ordering::Relaxed) } else { mock.fail_hf.load(Ordering::Relaxed) } {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let url = reqwest::Url::parse(&format!("http://local{uri}")).unwrap();
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        let search = params.contains_key("search") || civitai && !params.contains_key("period");
        let search_order = match params["sort"].as_str() { "likes" | "Most Liked" => "likes", "trendingScore" | "Highest Rated" => "trending", _ => "downloads" };
        let order = if search { "month" } else if params["sort"] == "Newest" || params["sort"] == "createdAt" { "new" } else if params["sort"] == "trendingScore" || params.get("period").is_some_and(|p| p == "Week") { "now" } else { "month" };
        let tag = &params[if civitai { "types" } else { "pipeline_tag" }];
        if search && let Some((rows, next)) = mock.pages.lock().unwrap().get(&format!("{tag}/{search_order}/{}", params.get("cursor").map_or("", String::as_str))).cloned() {
            let mut response = Json(if civitai { json!({"items": rows, "metadata": {"nextCursor": next}}) } else { json!(rows) }).into_response();
            if !civitai && let Some(next) = next { response.headers_mut().insert("link", format!("<http://local/api/models?cursor={next}>; rel=\"next\"").parse().unwrap()); }
            return response;
        }
        let rows = mock.pools.lock().unwrap().get(&format!("{tag}/{order}")).cloned().unwrap_or_else(|| vec![if civitai { civ() } else { hf() }]);
        Json(if civitai { json!({"items": rows}) } else { json!(rows) }).into_response()
    }

    async fn mock_server() -> (String, Arc<Mock>, tokio::task::JoinHandle<()>) {
        let mock = Arc::new(Mock::default());
        let app = axum::Router::new().fallback(get(mock_source)).with_state(mock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, mock, server)
    }

    #[tokio::test]
    async fn size_lookups_only_cover_returned_rows_and_at_most_four_run_together() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let rows: Vec<_> = (0..25).map(|n| json!({"id": format!("owner/model{n:02}"), "downloadsAllTime": 100 - n})).collect();
        for order in ["now", "month"] { mock.pools.lock().unwrap().insert(format!("image-to-image/{order}"), rows.clone()); }
        let config = SourceConfig { source_concurrency: 12, trending_cache_ttl_secs: 0, ..SourceConfig::default() };
        let client = configured_client(dir.path(), &origin, config.clone());
        let result = query(Some(&client), &TASKS[1], "now", 9, None).await;
        assert_eq!(result.items.len(), 9);
        assert!(result.items.iter().all(|r| r.size.as_ref().is_some_and(|s| s.fit == "unknown" && s.bytes == 4_000_000_000)));
        let details: Vec<_> = mock.calls.lock().unwrap().iter().filter(|(uri, _)| uri.path().starts_with("/api/models/")).cloned().collect();
        assert_eq!(details.len(), 9);
        assert_eq!(details.iter().map(|(uri, _)| format!("hf:{}", uri.path().strip_prefix("/api/models/").unwrap())).collect::<BTreeSet<_>>(), result.items.iter().map(|r| r.id.clone()).collect());
        assert!(details.iter().all(|(uri, _)| uri.query() == Some("blobs=true")));
        assert_eq!(mock.max_in_flight.load(Ordering::SeqCst), 4);
        let paths: Vec<_> = std::fs::read_dir(dir.path().join("cache")).unwrap().map(|p| p.unwrap().path()).collect();
        let cached: Vec<Value> = paths.iter().map(|p| serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()).collect();
        assert_eq!(cached.iter().filter(|v| v["builds"]["hf:owner/model00"].is_array()).count(), 1);
        drop(client);
        let restarted = configured_client(dir.path(), &origin, config);
        assert_eq!(query(Some(&restarted), &TASKS[1], "now", 9, None).await.items.len(), 9);
        assert_eq!(mock.calls.lock().unwrap().iter().filter(|(uri, _)| uri.path().starts_with("/api/models/")).count(), 9);
        server.abort();
    }

    #[tokio::test]
    async fn failed_size_lookup_keeps_the_row_and_list_status() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        mock.backoff_details.store(true, Ordering::Relaxed);
        let client = client(dir.path(), &origin);
        let result = query(Some(&client), &TASKS[1], "now", 1, None).await;
        assert!(client.backing_off(false));
        assert_eq!(result.sources.huggingface, "ok");
        assert_eq!(result.sources.civitai, "off");
        assert_eq!(result.items.len(), 1);
        assert!(result.items[0].size.is_none());
        server.abort();
    }

    #[tokio::test]
    async fn civitai_sizes_use_list_files_and_cache_builds_without_a_detail_request() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let record: Value = serde_json::from_str(include_str!("../tests/fixtures/media-size-civitai.sample.json")).unwrap();
        for order in ["now", "month"] { mock.pools.lock().unwrap().insert(format!("Checkpoint/{order}"), vec![record.clone()]); }
        let result = query(Some(&client(dir.path(), &origin)), &TASKS[0], "now", 50, None).await;
        let size = result.items.iter().find(|r| r.source == "civitai").unwrap().size.as_ref().unwrap();
        assert_eq!((size.bytes, size.build.as_str(), size.builds), (2_560_000_512, "fp8", 4));
        assert_eq!(result.sources.civitai, "no-token");
        assert!(!mock.calls.lock().unwrap().iter().any(|(uri, _)| uri.path().starts_with("/api/v1/models/")));
        let cached: Vec<Value> = std::fs::read_dir(dir.path().join("cache")).unwrap().map(|p| serde_json::from_slice(&std::fs::read(p.unwrap().path()).unwrap()).unwrap()).collect();
        assert_eq!(cached.iter().filter(|v| v["builds"]["civitai:42"].as_array().is_some_and(|a| a.len() == 5)).count(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_search_merges_sorts_caps_and_caches_source_queries() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut civ_record = civ();
        civ_record["name"] = json!(huggingface(&hf(), now()).unwrap().name);
        mock.pools.lock().unwrap().insert("text-to-image/month".into(), vec![hf(), hf()]);
        mock.pools.lock().unwrap().insert("Checkpoint/month".into(), vec![civ_record]);
        let client = configured_client(dir.path(), &origin, SourceConfig { trending_cache_ttl_secs: 900, ..SourceConfig::default() });
        let result = catalog(Some(&client), &TASKS[0], "portrait", 1, None).await;
        assert_eq!(result.window, "all");
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].also.len(), 1);
        assert_eq!(result.items[0].also[0].source, "civitai");
        assert_eq!(result.sources.huggingface, "ok");
        assert_eq!(result.sources.civitai, "no-token");
        let call_count = mock.calls.lock().unwrap().len();
        let _ = catalog(Some(&client), &TASKS[0], "portrait", 1, None).await;
        assert_eq!(mock.calls.lock().unwrap().len(), call_count);
        let calls = mock.calls.lock().unwrap();
        let urls: Vec<_> = calls.iter().filter(|(uri, _)| uri.path() == "/api/models" || uri.path() == "/api/v1/models").map(|(uri, _)| uri.to_string()).collect();
        assert!(urls.iter().any(|url| url.contains("search=portrait") && url.contains("pipeline_tag=text-to-image")));
        assert!(urls.iter().any(|url| url.contains("query=portrait") && url.contains("types=Checkpoint")));
        drop(calls);
        server.abort();
    }

    #[tokio::test]
    async fn empty_catalog_search_omits_civitai_query_parameter() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = configured_client(dir.path(), &origin, SourceConfig { trending_cache_ttl_secs: 0, ..SourceConfig::default() });
        let _ = client.search_page("Checkpoint", true, "", "downloads", None).await.unwrap();
        let calls = mock.calls.lock().unwrap();
        let uri = calls.iter().find(|(uri, _)| uri.path() == "/api/v1/models").unwrap().0.to_string();
        assert!(!uri.contains("query="));
        drop(calls);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_search_keeps_successful_source_rows_when_the_other_source_fails() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        mock.fail_hf.store(true, Ordering::Relaxed);
        let result = catalog(Some(&client(dir.path(), &origin)), &TASKS[0], "", 24, None).await;
        assert_eq!(result.sources.huggingface, "error");
        assert_eq!(result.sources.civitai, "no-token");
        assert!(result.items.iter().all(|item| item.source == "civitai"));
        assert!(!result.items.is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn catalog_search_orders_null_download_counts_last() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut known = hf();
        known["id"] = json!("owner/known");
        known["downloadsAllTime"] = json!(10);
        let mut unknown = hf();
        unknown["id"] = json!("owner/unknown");
        unknown["downloadsAllTime"] = Value::Null;
        mock.pools.lock().unwrap().insert("image-to-image/month".into(), vec![unknown, known]);
        let result = catalog(Some(&client(dir.path(), &origin)), &TASKS[1], "", 24, None).await;
        assert_eq!(result.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["hf:owner/known", "hf:owner/unknown"]);
        server.abort();
    }

    fn client(dir: &Path, origin: &str) -> SourceClient {
        configured_client(dir, origin, SourceConfig { trending_cache_ttl_secs: 0, ..SourceConfig::default() })
    }

    fn configured_client(dir: &Path, origin: &str, config: SourceConfig) -> SourceClient {
        let mut client = SourceClient::new(dir.join("cache"), config).unwrap().with_endpoints(origin, origin);
        client.clear_test_token();
        client
    }

    fn search_rows(mock: &Mock, tag: &str, cursor: &str, rows: Vec<Value>, next: Option<&str>) {
        for order in ["downloads", "likes", "trending"] {
            mock.pages.lock().unwrap().insert(format!("{tag}/{order}/{cursor}"), (rows.clone(), next.map(str::to_string)));
        }
    }

    #[tokio::test]
    async fn catalog_orders_scores_counts_and_release_ages() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        search_rows(&mock, "image-to-image", "", vec![
            json!({"id":"owner/a", "downloadsAllTime":1000, "likes":1, "createdAt":"2020-01-01T00:00:00Z", "lastModified":"2026-10-18T00:00:00Z"}),
            json!({"id":"owner/b", "downloadsAllTime":100, "likes":100, "createdAt":"2026-10-01T00:00:00Z"}),
            json!({"id":"owner/c", "downloadsAllTime":50, "likes":5, "createdAt":"2026-10-17T00:00:00Z", "lastModified":"2020-01-01T00:00:00Z"}),
            json!({"id":"owner/d", "likes":5}),
        ], None);
        let client = client(dir.path(), &origin);
        for (sort, expected) in [("best", ["hf:owner/b", "hf:owner/a", "hf:owner/c", "hf:owner/d"]), ("downloads", ["hf:owner/a", "hf:owner/b", "hf:owner/c", "hf:owner/d"]), ("likes", ["hf:owner/b", "hf:owner/c", "hf:owner/d", "hf:owner/a"]), ("new", ["hf:owner/c", "hf:owner/b", "hf:owner/a", "hf:owner/d"])] {
            let result = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions { sort, ..SearchOptions::default() }).await;
            assert_eq!(ids(&result.list.items), expected);
            assert!(result.next_cursor.is_none());
        }
        let calls = mock.calls.lock().unwrap();
        for order in ["downloads", "likes", "trendingScore"] { assert!(calls.iter().any(|(uri, _)| uri.query().unwrap().contains(&format!("sort={order}")))); }
        assert!(calls.iter().all(|(uri, _)| uri.query().unwrap().contains("lastModified") && uri.query().unwrap().contains("limit=100")));
        drop(calls);
        let at = timestamp("2026-10-18T00:00:00Z").unwrap();
        let row = civitai(&json!({"id":1, "name":"Activity", "modelVersions":[{"publishedAt":"2020-01-01T00:00:00Z"}, {"createdAt":"2026-10-17T00:00:00Z"}]}), at).unwrap();
        assert_eq!(row.activity_days, Some(1));
        assert!(row.age_days.unwrap() > 730);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_floors_count_missing_and_boundary_counts() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        search_rows(&mock, "image-to-image", "", vec![
            json!({"id":"owner/low", "downloadsAllTime":49, "likes":4}),
            json!({"id":"owner/downloads", "downloadsAllTime":50}),
            json!({"id":"owner/likes", "likes":5}),
            json!({"id":"owner/missing"}),
        ], None);
        let client = client(dir.path(), &origin);
        let filtered = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions::default()).await;
        assert_eq!(filtered.hidden.floors, 2);
        assert_eq!(filtered.list.items.len(), 2);
        let all = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions { floors: false, ..SearchOptions::default() }).await;
        assert_eq!(all.hidden.floors, 0);
        assert_eq!(all.list.items.len(), 4);
        assert!(serde_json::to_value(all).unwrap().get("total").is_none());
        server.abort();
    }

    #[tokio::test]
    async fn catalog_folds_only_quants_with_a_present_base() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut rows = vec![json!({"id":"owner/base", "downloadsAllTime":100})];
        for relation in ["quantized", "finetune", "adapter", "merge"] { rows.push(json!({"id":format!("owner/{relation}"), "downloadsAllTime":200, "tags":[format!("base_model:{relation}:owner/base")]})); }
        rows.push(json!({"id":"owner/orphan", "downloadsAllTime":100, "tags":["base_model:quantized:owner/absent"]}));
        search_rows(&mock, "image-to-image", "", rows, None);
        let client = client(dir.path(), &origin);
        let result = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions::default()).await;
        assert_eq!(result.list.items.len(), 5);
        let base = result.list.items.iter().find(|row| row.id == "hf:owner/base").unwrap();
        assert_eq!(base.downloads, Some(100));
        assert_eq!(base.folded.len(), 1);
        assert_eq!((base.folded[0].id.as_str(), base.folded[0].relation.as_str()), ("hf:owner/quantized", "quantized"));
        for id in ["finetune", "adapter", "merge", "orphan"] { assert!(result.list.items.iter().any(|row| row.id == format!("hf:owner/{id}"))); }
        assert_eq!(catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions { fold: false, ..SearchOptions::default() }).await.list.items.len(), 6);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_extends_cursors_freezes_served_rows_and_rebuilds_after_eviction() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        search_rows(&mock, "image-to-image", "", vec![json!({"id":"owner/a", "downloadsAllTime":100}), json!({"id":"owner/b", "downloadsAllTime":90}), json!({"id":"owner/c", "downloadsAllTime":80})], Some("second"));
        search_rows(&mock, "image-to-image", "second", vec![json!({"id":"owner/d", "downloadsAllTime":1000}), json!({"id":"owner/e", "downloadsAllTime":900})], None);
        let client = client(dir.path(), &origin);
        let options = SearchOptions { sort: "downloads", ..SearchOptions::default() };
        let first = catalog_page(Some(&client), &TASKS[1], "", 2, None, &options).await;
        assert_eq!(ids(&first.list.items), ["hf:owner/a", "hf:owner/b"]);
        let second_options = SearchOptions { cursor: first.next_cursor.as_deref(), ..options };
        let second = catalog_page(Some(&client), &TASKS[1], "", 2, None, &second_options).await;
        assert_eq!(ids(&second.list.items), ["hf:owner/d", "hf:owner/e"]);
        assert!(second.next_cursor.is_some());
        let first_again = catalog_page(Some(&client), &TASKS[1], "", 2, None, &options).await;
        assert_eq!(ids(&first_again.list.items), ids(&first.list.items));
        let last_options = SearchOptions { cursor: second.next_cursor.as_deref(), ..options };
        let last = catalog_page(Some(&client), &TASKS[1], "", 2, None, &last_options).await;
        assert_eq!(ids(&last.list.items), ["hf:owner/c"]);
        assert!(last.next_cursor.is_none());
        let all: Vec<_> = first.list.items.iter().chain(&second.list.items).chain(&last.list.items).map(|row| &row.id).collect();
        assert_eq!(all.len(), all.iter().copied().collect::<BTreeSet<_>>().len());
        let narrow = catalog_page(Some(&client), &TASKS[1], "", 1, None, &options).await;
        assert!(cursor_parts(narrow.next_cursor.as_deref().unwrap()).is_some());
        client.search_pools.lock().await.pools.clear();
        let narrow_next = catalog_page(Some(&client), &TASKS[1], "", 1, None, &SearchOptions { cursor: narrow.next_cursor.as_deref(), ..options }).await;
        assert_eq!(ids(&narrow_next.list.items), ["hf:owner/b"]);
        client.search_pools.lock().await.pools.clear();
        let rebuilt = catalog_page(Some(&client), &TASKS[1], "", 1, None, &last_options).await;
        assert_eq!(ids(&rebuilt.list.items), ids(&last.list.items));
        assert!(rebuilt.next_cursor.is_none());
        assert_eq!(mock.calls.lock().unwrap().iter().filter(|(uri, _)| uri.query().unwrap().contains("cursor=second")).count(), 3);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_civitai_cursors_and_failing_source_keep_rows() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        mock.fail_hf.store(true, Ordering::Relaxed);
        search_rows(&mock, "Checkpoint", "", vec![json!({"id":1, "name":"First", "stats":{"downloadCount":100}})], Some("civ-next"));
        search_rows(&mock, "Checkpoint", "civ-next", vec![json!({"id":2, "name":"Second", "stats":{"downloadCount":90}})], None);
        let client = client(dir.path(), &origin);
        let first = catalog_page(Some(&client), &TASKS[0], "portrait", 1, None, &SearchOptions::default()).await;
        assert_eq!(first.list.sources.huggingface, "error");
        assert_eq!(first.list.sources.civitai, "no-token");
        assert_eq!(ids(&first.list.items), ["civitai:1"]);
        let second = catalog_page(Some(&client), &TASKS[0], "portrait", 1, None, &SearchOptions { cursor: first.next_cursor.as_deref(), ..SearchOptions::default() }).await;
        assert_eq!(ids(&second.list.items), ["civitai:2"]);
        assert!(second.next_cursor.is_none());
        let calls = mock.calls.lock().unwrap();
        let urls: Vec<_> = calls.iter().filter(|(uri, _)| uri.path() == "/api/v1/models").map(|(uri, _)| uri.to_string()).collect();
        assert_eq!(urls.len(), 6);
        for order in ["Most+Downloaded", "Most+Liked", "Highest+Rated"] { assert!(urls.iter().any(|uri| uri.contains(&format!("sort={order}")))); }
        assert!(urls.iter().any(|uri| uri.contains("cursor=civ-next")));
        assert!(urls.iter().all(|uri| !uri.contains("page=") && uri.contains("query=portrait")));
        drop(calls);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_bounds_cache_depth_and_honors_backoff() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        mock.backoff_hf.store(true, Ordering::Relaxed);
        let client = client(dir.path(), &origin);
        let result = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions::default()).await;
        assert_eq!(result.list.sources.huggingface, "backing_off");
        assert!(result.next_cursor.is_none());
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
        for n in 0..17 { catalog_page(Some(&client), &TASKS[1], &format!("query{n}"), 50, None, &SearchOptions::default()).await; }
        assert_eq!(client.search_pools.lock().await.pools.len(), 16);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_stops_at_a_thousand_rows_and_expires_pools() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        for page in 0..10 {
            let cursor = if page == 0 { String::new() } else { format!("page{page}") };
            let rows = (page * 100..(page + 1) * 100).map(|n| json!({"id":format!("owner/model{n:04}"), "downloadsAllTime":10000 - n})).collect();
            search_rows(&mock, "image-to-image", &cursor, rows, Some(&format!("page{}", page + 1)));
        }
        let client = client(dir.path(), &origin);
        let mut cursor = None;
        let mut all = Vec::new();
        loop {
            let result = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions { sort: "downloads", cursor: cursor.as_deref(), ..SearchOptions::default() }).await;
            all.extend(result.list.items);
            cursor = result.next_cursor;
            if cursor.is_none() { break }
        }
        assert_eq!(all.len(), 1000);
        assert_eq!(all.iter().map(|row| &row.id).collect::<BTreeSet<_>>().len(), 1000);
        assert!(all.windows(2).all(|rows| rows[0].downloads >= rows[1].downloads));
        assert_eq!(mock.calls.lock().unwrap().len(), 30);
        {
            let mut cache = client.search_pools.lock().await;
            let pool = cache.pools.values_mut().next().unwrap();
            assert_eq!(pool.raw.len(), 1000);
            pool.created = now() - 901;
        }
        let first = catalog_page(Some(&client), &TASKS[1], "", 50, None, &SearchOptions { sort: "downloads", ..SearchOptions::default() }).await;
        assert_eq!(first.list.items[0].id, all[0].id);
        assert_eq!(client.search_pools.lock().await.pools.values().next().unwrap().raw.len(), 100);
        server.abort();
    }

    #[tokio::test]
    async fn catalog_folds_new_quants_under_served_parents_and_keeps_hidden_counts() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        search_rows(&mock, "image-to-image", "", vec![json!({"id":"owner/base", "downloadsAllTime":100}), json!({"id":"owner/hidden"})], Some("next"));
        search_rows(&mock, "image-to-image", "next", vec![json!({"id":"owner/quant", "downloadsAllTime":1000, "tags":["base_model:quantized:owner/base"]}), json!({"id":"owner/last", "downloadsAllTime":90})], None);
        let client = client(dir.path(), &origin);
        let first = catalog_page(Some(&client), &TASKS[1], "", 1, None, &SearchOptions::default()).await;
        assert_eq!(first.hidden.floors, 1);
        assert_eq!(ids(&first.list.items), ["hf:owner/base"]);
        let second = catalog_page(Some(&client), &TASKS[1], "", 1, None, &SearchOptions { cursor: first.next_cursor.as_deref(), ..SearchOptions::default() }).await;
        assert_eq!(second.hidden.floors, 1);
        assert_eq!(ids(&second.list.items), ["hf:owner/last"]);
        assert!(second.next_cursor.is_none());
        let first_again = catalog_page(Some(&client), &TASKS[1], "", 1, None, &SearchOptions::default()).await;
        assert_eq!(ids(&first_again.list.items), ids(&first.list.items));
        assert_eq!(first_again.list.items[0].folded[0].id, "hf:owner/quant");
        server.abort();
    }

    #[test]
    fn catalog_rejects_invalid_options_and_cursors() {
        for (key, value) in [("sort", "rated"), ("floors", "true"), ("fold", "2"), ("cursor", ""), ("cursor", "bad"), ("cursor", &format!("{}_1001", "a".repeat(64))), ("cursor", &format!("{}_-1", "a".repeat(64)))] {
            let params = HashMap::from([("task".into(), "make-picture".into()), (key.into(), value.into())]);
            assert!(search_params(&params).is_none(), "{key}={value}");
        }
        assert!(cursor_parts(&format!("{}_50_{}", "a".repeat(64), hex::encode("[[0,1]]"))).is_some());
        for (offset, fills) in [(1001, "[[0,1]]"), (1, "[]"), (1, "[[0,0]]"), (1, "[[0,1],[0,2]]"), (1, "[[0,1],[1001,1]]"), (1, "[[1,1]]")] {
            assert!(cursor_parts(&format!("{}_{offset}_{}", "a".repeat(64), hex::encode(fills))).is_none());
        }
    }

    #[tokio::test]
    async fn queries_keep_lifetime_figures_and_correct_rank_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        for window in ["now", "rising", "new"] {
            let result = query(Some(&client), &TASKS[0], window, 50, None).await;
            assert_eq!(result.sources.huggingface, "ok");
            assert_eq!(result.sources.civitai, "no-token");
            for row in result.items {
                assert_eq!((row.week_rank, row.month_rank), (Some(1), Some(1)));
                if row.source == "hf" { assert_eq!((row.downloads, row.likes), (Some(2571722), Some(4494))); }
                else { assert_eq!((row.downloads, row.likes), (Some(253413), Some(11751))); }
            }
        }
        assert!(!client.backing_off(true));
        let calls: Vec<_> = mock.calls.lock().unwrap().iter().filter(|(uri, _)| ["/api/models", "/api/v1/models"].contains(&uri.path())).cloned().collect();
        assert_eq!(calls.len(), 14);
        assert!(calls.iter().all(|(uri, auth)| !auth && ["/api/models", "/api/v1/models"].contains(&uri.path())));
        for (uri, _) in &calls {
            let url = reqwest::Url::parse(&format!("http://local{uri}")).unwrap();
            let pairs = url.query_pairs().into_owned().collect::<Vec<_>>();
            assert!(pairs.contains(&("limit".into(), "100".into())));
            if uri.path() == "/api/models" {
                let expands = pairs.iter().filter(|(k, _)| k == "expand[]").map(|(_, v)| v.as_str()).collect::<BTreeSet<_>>();
                assert_eq!(expands, ["downloadsAllTime", "likes", "createdAt", "tags", "cardData"].into_iter().collect());
                assert!(pairs.contains(&("direction".into(), "-1".into())));
            }
        }
        for query in ["sort=trendingScore", "sort=downloads", "sort=createdAt", "period=Week", "period=Month", "sort=Newest"] {
            assert!(calls.iter().any(|(uri, _)| uri.query().unwrap().contains(query)));
        }
        server.abort();
    }

    #[tokio::test]
    async fn new_unions_all_six_pools_and_preserves_null_ranks() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut pools = BTreeMap::new();
        for (index, order) in ["now", "month", "new"].iter().enumerate() {
            let fresh = json!({"id": format!("owner/fresh{index}"), "createdAt": "9999-01-01T00:00:00Z", "downloadsAllTime": 100 - index});
            pools.insert(format!("text-to-image/{order}"), vec![fresh]);
            let fresh = json!({"id": index + 1, "name": format!("Civitai fresh{index}"), "modelVersions": [{"publishedAt": "9999-01-01T00:00:00Z"}], "stats": {"downloadCount": 90 - index}});
            pools.insert(format!("Checkpoint/{order}"), vec![fresh]);
        }
        *mock.pools.lock().unwrap() = pools;
        let result = query(Some(&client(dir.path(), &origin)), &TASKS[0], "new", 50, None).await;
        assert_eq!(ids(&result.items), ["hf:owner/fresh0", "hf:owner/fresh1", "hf:owner/fresh2", "civitai:1", "civitai:2", "civitai:3"]);
        for row in [&result.items[2], &result.items[5]] { assert_eq!((row.week_rank, row.month_rank), (None, None)); }
        assert_eq!(mock.calls.lock().unwrap().iter().filter(|(uri, _)| !uri.path().starts_with("/api/models/")).count(), 6);
        server.abort();
    }

    #[tokio::test]
    async fn multiple_tags_and_types_keep_best_ranks_and_deduplicate() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let task = Task { hf_pipeline_tags: &["tag-a", "tag-b"], civitai_types: &["type-a", "type-b"], ..TASKS[0] };
        let mut other_hf = hf();
        other_hf["id"] = json!("owner/unrelated");
        let mut other_civ = civ();
        other_civ["id"] = json!(1);
        for order in ["now", "month"] {
            mock.pools.lock().unwrap().insert(format!("tag-a/{order}"), vec![other_hf.clone(), hf()]);
            mock.pools.lock().unwrap().insert(format!("type-a/{order}"), vec![other_civ.clone(), civ()]);
        }
        let result = query(Some(&client(dir.path(), &origin)), &task, "now", 50, None).await;
        assert_eq!(result.items.len(), 4);
        assert_eq!(result.items.iter().filter(|r| r.week_rank == Some(1) && r.month_rank == Some(1)).count(), 4);
        server.abort();
    }

    #[tokio::test]
    async fn civitai_stays_ok_when_details_would_rate_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let env_file = dir.path().join("test.env");
        std::fs::write(&env_file, "COGITATOR_TEST_CIVITAI=fixture-token\n").unwrap();
        let client = SourceClient::new(dir.path().join("cache"), SourceConfig { civitai_token_env: "COGITATOR_TEST_CIVITAI".into(), civitai_env_file: Some(env_file), ..SourceConfig::default() }).unwrap().with_endpoints(&origin, &origin);
        assert_eq!(query(Some(&client), &TASKS[0], "rising", 50, None).await.sources.civitai, "ok");
        assert!(!client.backing_off(true));
        assert_eq!(mock.calls.lock().unwrap().iter().filter(|(uri, _)| !uri.path().starts_with("/api/models/")).count(), 4);
        assert!(mock.calls.lock().unwrap().iter().all(|(uri, _)| !uri.path().starts_with("/api/v1/models/")));
        server.abort();
    }

    #[tokio::test]
    async fn failures_empty_lists_and_backoff_preserve_the_other_source() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        mock.fail_hf.store(true, Ordering::Relaxed);
        let result = query(Some(&client), &TASKS[0], "now", 50, None).await;
        assert_eq!(result.sources.huggingface, "error");
        assert_eq!(result.sources.civitai, "no-token");
        assert_eq!(result.items.len(), 1);
        mock.fail_hf.store(false, Ordering::Relaxed);
        mock.pools.lock().unwrap().insert("text-to-image/now".into(), vec![]);
        mock.pools.lock().unwrap().insert("text-to-image/month".into(), vec![]);
        mock.fail_civ.store(true, Ordering::Relaxed);
        let result = query(Some(&client), &TASKS[0], "now", 50, None).await;
        assert!(result.items.is_empty());
        assert_eq!(result.sources.huggingface, "ok");
        assert_eq!(result.sources.civitai, "error");
        mock.fail_civ.store(false, Ordering::Relaxed);
        mock.backoff_hf.store(true, Ordering::Relaxed);
        let result = query(Some(&client), &TASKS[0], "now", 50, None).await;
        assert_eq!(result.sources.huggingface, "error");
        assert_eq!(result.sources.civitai, "no-token");
        assert!(client.backing_off(false));
        assert!(!client.backing_off(true));
        let before = mock.calls.lock().unwrap().len();
        assert_eq!(query(Some(&client), &TASKS[1], "now", 50, None).await.sources.civitai, "off");
        assert_eq!(mock.calls.lock().unwrap().len(), before);
        let response = serde_json::to_value(query(None, &TASKS[0], "now", 50, None).await).unwrap();
        assert_eq!(response.as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(), ["task", "window", "items", "host", "fetched_at", "sources"].into_iter().collect());
        assert_eq!(response["sources"]["huggingface"], "error");
        server.abort();
    }

    #[tokio::test]
    async fn trending_cache_survives_restart_and_limits_are_capped() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let config = SourceConfig { trending_cache_ttl_secs: u64::MAX, ..SourceConfig::default() };
        let client = configured_client(dir.path(), &origin, config.clone());
        assert_eq!(client.trending_query("text-to-image", false, "month", 1000).await.unwrap().len(), 1);
        assert!(mock.calls.lock().unwrap()[0].0.query().unwrap().contains("limit=100"));
        let cache_path = std::fs::read_dir(dir.path().join("cache")).unwrap().next().unwrap().unwrap().path();
        let mut cached: Value = serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
        cached["fetched_at"] = json!(now() - 86401);
        std::fs::write(&cache_path, serde_json::to_vec(&cached).unwrap()).unwrap();
        mock.fail_hf.store(true, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, "month", 100).await.is_err());
        mock.fail_hf.store(false, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, "month", 100).await.is_ok());
        let calls = mock.calls.lock().unwrap().len();
        drop(client);
        let restarted = configured_client(dir.path(), &origin, config);
        assert!(restarted.trending_query("text-to-image", false, "month", 100).await.is_ok());
        assert_eq!(mock.calls.lock().unwrap().len(), calls);
        server.abort();
    }

    #[tokio::test]
    async fn task_routes_use_gateway_auth_and_validate_queries_and_hosts() {
        use cogitator_core::keys::{KeyStore, Scope};
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, source_server) = mock_server().await;
        let mut config: cogitator_core::config::Config = toml::from_str("data_dir = '.'").unwrap();
        config.data_dir = dir.path().to_path_buf();
        let manager = Manager::new(&config);
        assert_eq!(store_dir(&manager), dir.path().join("media").join("models"));
        let keys_path = dir.path().join("keys.json");
        let mut keys = KeyStore::open(&keys_path).unwrap();
        let key = keys.create("trending", Scope::Infer).unwrap();
        let mut state = crate::gateway::app_state(manager, keys_path).unwrap();
        state.sources = Some(Arc::new(client(dir.path(), &origin)));
        let expected_host = serde_json::to_value(media_sizes::host_summary(crate::gateway::host_specs(&state).first())).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1/media", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, crate::gateway::router(state)).await.unwrap() });
        let http = reqwest::Client::new();
        let url = |path: &str, pairs: &[(&str, &str)]| {
            let mut url = reqwest::Url::parse(&format!("{base}/{path}")).unwrap();
            url.query_pairs_mut().extend_pairs(pairs.iter().copied());
            url
        };
        for route in ["tasks", "trending?task=make-picture&window=now", "trending?task=make-picture&window=rising", "trending?task=make-picture&window=new", "search?task=make-picture", "picks", "sizes?ids=hf:owner/weights,civitai:42"] {
            assert_eq!(http.get(format!("{base}/{route}")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
            let response = http.get(format!("{base}/{route}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let value: Value = response.json().await.unwrap();
            if route == "tasks" { assert_eq!(value["tasks"].as_array().unwrap().len(), 10); }
            if route == "picks" { assert_eq!(value, json!({"version": 1, "updated": null, "tasks": {}})); }
            if route.starts_with("sizes") || route.starts_with("trending") { assert_eq!(value["host"], expected_host); }
            if route.starts_with("sizes") {
                assert_eq!(value["sizes"].as_object().unwrap().len(), 2);
                assert!(value["sizes"]["civitai:42"]["bytes"].as_u64().is_some());
                assert!(value["sizes"]["hf:owner/weights"]["bytes"].as_u64().is_some());
                assert!(value["fetched_at"].as_u64().is_some());
            }
            if route.starts_with("search") {
                assert_eq!(value.as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(), ["task", "window", "items", "host", "fetched_at", "sources", "next_cursor", "hidden"].into_iter().collect());
                assert_eq!(value["window"], "all");
                assert!(value["next_cursor"].is_null());
                assert_eq!(value["hidden"]["floors"], 0);
            }
        }
        for host in ["missing-host", expected_host["name"].as_str().unwrap()] {
            for route in ["sizes?ids=hf:owner/weights", "trending?task=make-picture"] {
                let value: Value = http.get(url(route, &[("host", host)])).bearer_auth(&key).send().await.unwrap().json().await.unwrap();
                assert_eq!(value["host"], expected_host);
            }
        }
        let before = mock.calls.lock().unwrap().len();
        for ids in [None, Some(""), Some("hf:owner/repo,"), Some("hf:owner"), Some("hf:../bad"), Some("civitai:0"), Some("civitai:-1"), Some("civitai:1:2"), Some("civitai:18446744073709551616"), Some("https://example.com"), Some("hf:owner/repo,civitai:bad")] {
            let pairs = ids.map(|ids| vec![("ids", ids)]).unwrap_or_default();
            let response = http.get(url("sizes", &pairs)).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.json::<Value>().await.unwrap(), json!({"error": {"message": "Send ids as 1 to 20 comma-separated ids: hf:owner/repo or civitai:<positive integer>.", "code": "source_error"}}));
        }
        let too_many = std::iter::repeat_n("civitai:42", 21).collect::<Vec<_>>().join(",");
        assert_eq!(http.get(url("sizes", &[("ids", &too_many)])).bearer_auth(&key).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(mock.calls.lock().unwrap().len(), before);
        let twenty = std::iter::repeat_n("civitai:42", 20).collect::<Vec<_>>().join(",");
        let response = http.get(url("sizes", &[("ids", &twenty)])).bearer_auth(&key).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap()["sizes"].as_object().unwrap().len(), 1);
        mock.fail_details.store(true, Ordering::Relaxed);
        let response = http.get(format!("{base}/sizes?ids=hf:owner/failed,civitai:999")).bearer_auth(&key).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap()["sizes"], json!({"hf:owner/failed": null, "civitai:999": null}));
        for query in ["", "?task=make-picture&window=30d", "?task=make-picture&window=90d", "?task=unknown", "?task=make-picture&window=year", "?task=make-picture&limit=0", "?task=make-picture&limit=51", "?task=make-picture&limit=bad"] {
            let response = http.get(format!("{base}/trending{query}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let error = response.json::<Value>().await.unwrap();
            assert_eq!(error["error"]["code"], "source_error");
            assert_eq!(error["error"]["message"], "This trending query is invalid. It needs a listed task, a window (now, rising, or new), and a limit from 1 to 50.");
        }
        let picks_dir = dir.path().join("media").join("models");
        for query in ["", "?task=unknown", "?task=make-picture&limit=0", "?task=make-picture&limit=51", "?task=make-picture&limit=no", "?task=make-picture&cursor=bad", "?task=make-picture&sort=bad", "?task=make-picture&fold=2", "?task=make-picture&floors=bad"] {
            let response = http.get(format!("{base}/search{query}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.json::<Value>().await.unwrap()["error"]["code"], "source_error");
        }
        let mismatch = format!("{}_1_{}", "a".repeat(64), hex::encode("[[0,1]]"));
        assert_eq!(http.get(url("search", &[("task", "make-picture"), ("cursor", &mismatch)])).bearer_auth(&key).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        tokio::fs::create_dir_all(&picks_dir).await.unwrap();
        tokio::fs::write(picks_dir.join("picks.json"), include_bytes!("../data/picks.example.json")).await.unwrap();
        let picks: Value = http.get(format!("{base}/picks")).bearer_auth(&key).send().await.unwrap().json().await.unwrap();
        assert_eq!(picks["tasks"]["make-picture"]["pick"]["id"], "hf:example/image-model");
        assert!(picks.get("note").is_none());
        tokio::fs::write(picks_dir.join("picks.json"), b"{").await.unwrap();
        let picks = http.get(format!("{base}/picks")).bearer_auth(&key).send().await.unwrap();
        assert_eq!(picks.status(), StatusCode::OK);
        assert_eq!(picks.json::<Value>().await.unwrap(), json!({"version": 1, "updated": null, "tasks": {}, "error": "picks.json is unreadable or malformed"}));
        server.abort();
        source_server.abort();
    }

    #[test]
    fn configured_store_applies_to_picks() {
        let dir = tempfile::tempdir().unwrap();
        let config: cogitator_core::config::Config = serde_json::from_value(json!({"data_dir": dir.path(), "media": {"comfyui_dir": dir.path().join("unused"), "store_dir": dir.path().join("chosen-store")}})).unwrap();
        assert_eq!(store_dir(&Manager::new(&config)), dir.path().join("chosen-store"));
    }
}
