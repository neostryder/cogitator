//! Task activity, daily cumulative counters, and locally curated picks.

use crate::gateway::AppState;
use crate::manager::Manager;
use crate::sources::{SourceClient, SourceError, SourceStatus};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: u64 = 86400;
const SNAPSHOT_RETRY: u64 = 900;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub downloads: Option<i64>,
    pub likes: Option<i64>,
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
    pub downloads_total: Option<u64>,
    pub momentum: Option<f64>,
    pub likes: Option<u64>,
    pub trend_score: Option<f64>,
    pub age_days: Option<u64>,
    pub change: Change,
    pub thumbnail: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub state: String,
    pub since: Option<u64>,
    pub days_collected: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TrendingResponse {
    pub task: String,
    pub window: String,
    pub items: Vec<Item>,
    pub status: Status,
    pub fetched_at: u64,
    pub sources: SourceStatus,
}

struct Activity {
    item: Item,
    signal: Option<u64>,
    updated_days: Option<u64>,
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

fn day_name(mut day: u64) -> String {
    let mut year = 1970;
    while day >= if leap(year) { 366 } else { 365 } {
        day -= if leap(year) { 366 } else { 365 };
        year += 1;
    }
    let mut month = 1;
    for count in month_days(year) {
        if day < count { break }
        day -= count;
        month += 1;
    }
    format!("{year:04}-{month:02}-{:02}", day + 1)
}

fn timestamp(value: &str) -> Option<u64> {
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

fn momentum(downloads: Option<u64>, total: Option<u64>) -> Option<f64> {
    let total = total?;
    let downloads = downloads?;
    if total == 0 { return None }
    Some((downloads as f64 / total as f64).clamp(0.0, 1.0))
}

fn huggingface(record: &Value, at: u64) -> Result<Activity, SourceError> {
    let variant = crate::sources::normalize_huggingface(record, None, "")?;
    let relation = record["cardData"]["base_model_relation"].as_str();
    let carries_base = record["cardData"].get("base_model").is_some() || record.get("base_model").is_some() || variant.tags.iter().any(|t| t.starts_with("base_model:"));
    let derivative = variant.base.as_deref().is_some_and(|base| Some(base) != record["id"].as_str()) || record["base_model"].as_str().is_some_and(|base| Some(base) != record["id"].as_str()) || record["base_model"].as_array().is_some_and(|parents| parents.iter().filter_map(Value::as_str).any(|base| Some(base) != record["id"].as_str())) || relation.is_some_and(|r| ["finetune", "merge", "adapter", "quantized"].contains(&r)) || variant.tags.iter().any(|t| ["finetune", "merge", "adapter", "quantized"].iter().any(|r| t.starts_with(&format!("base_model:{r}:"))));
    let kind = if derivative { "finetune" } else if carries_base || relation == Some("base") { "base" } else { "other" };
    Ok(Activity {
        signal: None,
        updated_days: age(record["lastModified"].as_str(), at),
        item: Item { id: variant.id, source: "hf".into(), name: variant.name, maker: variant.maker, url: variant.url, kind: kind.into(), downloads: variant.downloads, downloads_total: record["downloadsAllTime"].as_u64(), momentum: momentum(variant.downloads, record["downloadsAllTime"].as_u64()), likes: variant.likes, trend_score: record["trendingScore"].as_f64().filter(|n| n.is_finite()), age_days: age(record["createdAt"].as_str(), at), change: Change::default(), thumbnail: None },
    })
}

fn civitai(record: &Value, at: u64) -> Result<Activity, SourceError> {
    let id = record["id"].as_u64().ok_or(SourceError::Data)?;
    let name = string(record, "name").ok_or(SourceError::Data)?;
    let newest = record["modelVersions"].as_array().into_iter().flatten().max_by_key(|v| v["publishedAt"].as_str().and_then(timestamp));
    let created = record["modelVersions"].as_array().into_iter().flatten().filter_map(|v| v["publishedAt"].as_str().and_then(timestamp)).min();
    Ok(Activity {
        signal: record["stats"]["downloadCount"].as_u64(),
        updated_days: age(newest.and_then(|v| v["publishedAt"].as_str()), at),
        item: Item { id: format!("civitai:{id}"), source: "civitai".into(), name, maker: string(&record["creator"], "username"), url: format!("https://civitai.com/models/{id}"), kind: if record["type"].as_str() == Some("LORA") { "lora" } else { "other" }.into(), downloads: record["stats"]["downloadCount"].as_u64(), downloads_total: None, momentum: None, likes: record["stats"]["thumbsUpCount"].as_u64(), trend_score: None, age_days: created.map(|t| at.saturating_sub(t) / DAY), change: Change::default(), thumbnail: newest.and_then(|v| v["images"].as_array()?.first()).and_then(|v| string(v, "url")) },
    })
}

fn score(activity: &Activity) -> f64 {
    let item = &activity.item;
    let signal = if item.source == "hf" { item.trend_score.unwrap_or(0.0).max(0.0).ln_1p() } else { (activity.signal.unwrap_or(0) as f64).ln_1p() };
    signal + activity.updated_days.map_or(0.0, |d| 2.0 / (1.0 + d as f64 / 7.0)) + item.age_days.map_or(0.0, |d| 1.0 / (1.0 + d as f64 / 30.0))
}

fn ranked(items: Vec<Activity>, window: &str, limit: usize) -> Vec<Activity> {
    let mut unique = BTreeMap::new();
    for item in items {
        unique.entry(item.item.id.clone()).or_insert(item);
    }
    let mut items: Vec<Activity> = unique.into_values().filter(|a| match window {
        "rising" => a.item.age_days.is_some_and(|d| d > 30) && a.item.momentum.is_some(),
        "new" => a.item.age_days.is_some_and(|d| d <= 30),
        _ => true,
    }).collect();
    let rising_score = |a: &Activity| a.item.momentum.unwrap_or(0.0) * (a.item.downloads.unwrap_or(0) as f64).ln_1p();
    items.sort_by(|a, b| {
        match window {
            "rising" => rising_score(b).total_cmp(&rising_score(a)),
            "new" | "snapshot" => b.item.downloads.cmp(&a.item.downloads),
            _ => score(b).total_cmp(&score(a)),
        }.then_with(|| a.item.id.cmp(&b.item.id))
    });
    items.truncate(limit);
    items
}

async fn activity(client: &SourceClient, task: &Task, window: &str, limit: usize) -> (Vec<Activity>, SourceStatus) {
    let mut items = Vec::new();
    let mut sources = SourceStatus { huggingface: "off".into(), civitai: "off".into() };
    let at = now();
    let pool = if window == "snapshot" { limit } else { 100 };
    if !task.hf_pipeline_tags.is_empty() {
        let mut answered = false;
        let mut failed = false;
        let orders: &[&str] = match window { "now" => &["now"], "new" => &["month", "now"], _ => &["month"] };
        for tag in task.hf_pipeline_tags {
            for order in orders {
                if let Ok(rows) = client.trending_query(tag, false, order, pool).await {
                    answered = true;
                    for row in rows {
                        match huggingface(&row, at) { Ok(row) => items.push(row), Err(_) => failed = true }
                    }
                } else { failed = true; }
            }
        }
        sources.huggingface = if answered && !(window == "snapshot" && failed) { "ok" } else { "error" }.into();
    }
    if !task.civitai_types.is_empty() {
        let mut candidates = BTreeMap::new();
        let mut monthly = BTreeMap::new();
        let mut answered = false;
        let mut failed = false;
        let orders: &[&str] = match window { "now" => &["now", "month"], "new" => &["month", "new"], _ => &["month"] };
        for tag in task.civitai_types {
            for order in orders {
                if let Ok(rows) = client.trending_query(tag, true, order, pool).await {
                    if *order != "month" || window != "now" { answered = true; }
                    for row in rows {
                        let row = match civitai(&row, at) { Ok(row) => row, Err(_) => { failed = true; continue } };
                        if window == "now" && *order == "month" {
                            monthly.insert(row.item.id, row.item.downloads);
                        } else {
                            candidates.entry(row.item.id.clone()).or_insert(row);
                        }
                    }
                } else { failed = true; }
            }
        }
        let mut candidates: Vec<_> = candidates.into_values().collect();
        if window == "now" {
            for row in &mut candidates {
                row.item.downloads = monthly.get(&row.item.id).copied().flatten();
            }
        } else if window == "rising" && !candidates.is_empty() {
            candidates.sort_by(|a, b| b.item.downloads.cmp(&a.item.downloads).then_with(|| a.item.id.cmp(&b.item.id)));
            candidates.truncate(40);
            let results = stream::iter(candidates.into_iter().map(|mut row| async move {
                let detail = detail(client, &row.item.id).await?;
                row.item.downloads_total = detail.item.downloads_total;
                row.item.momentum = momentum(row.item.downloads, row.item.downloads_total);
                row.item.age_days = detail.item.age_days;
                Ok::<_, SourceError>(row)
            })).buffer_unordered(4).collect::<Vec<_>>().await;
            answered = results.iter().any(Result::is_ok);
            candidates = results.into_iter().filter_map(Result::ok).collect();
        }
        sources.civitai = if answered && !(window == "snapshot" && failed) { client.civitai_status() } else { "error" }.into();
        items.extend(candidates);
    }
    (ranked(items, window, limit), sources)
}

pub fn store_dir(manager: &Manager) -> PathBuf {
    manager.media_config().and_then(|m| m.store_dir.clone()).unwrap_or_else(|| manager.data_dir().join("media").join("models"))
}

#[derive(Debug, Serialize, Deserialize)]
struct Counter {
    id: String,
    downloads: Option<u64>,
    likes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Snapshot {
    day: String,
    tasks: BTreeMap<String, Vec<Counter>>,
}

struct SnapshotStore {
    root: PathBuf,
}

impl SnapshotStore {
    fn new(store: &Path) -> Self {
        Self { root: store.join("trending").join("snapshots") }
    }

    async fn write(&self, snapshot: &Snapshot) -> std::io::Result<()> {
        if parse_day(&snapshot.day).is_none() { return Err(std::io::ErrorKind::InvalidData.into()) }
        tokio::fs::create_dir_all(&self.root).await?;
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(std::io::Error::other)?;
        let temp = self.root.join(format!("{}.{}.tmp", snapshot.day, hex::encode(random)));
        let target = self.root.join(format!("{}.json", snapshot.day));
        let bytes = serde_json::to_vec(snapshot)?;
        let result = async {
            use tokio::io::AsyncWriteExt;
            let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temp).await?;
            file.write_all(&bytes).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&temp, target).await
        }.await;
        if result.is_err() { let _ = tokio::fs::remove_file(temp).await; }
        result
    }

    async fn read(&self, today: u64) -> std::io::Result<Vec<(u64, Snapshot)>> {
        let mut snapshots = Vec::new();
        let mut entries = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(snapshots),
            Err(e) => return Err(e),
        };
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let Some(name) = name.to_str().and_then(|n| n.strip_suffix(".json")) else { continue };
            let Some(day) = parse_day(name) else { continue };
            if day < today.saturating_sub(90) || day > today { continue }
            let snapshot: Snapshot = serde_json::from_slice(&tokio::fs::read(entry.path()).await?)?;
            if snapshot.day != name { return Err(std::io::ErrorKind::InvalidData.into()) }
            snapshots.push((day, snapshot));
        }
        snapshots.sort_by_key(|s| s.0);
        Ok(snapshots)
    }

    async fn prune(&self, today: u64) -> std::io::Result<()> {
        let mut entries = tokio::fs::read_dir(&self.root).await?;
        while let Some(entry) = entries.next_entry().await? {
            if let Some(day) = entry.file_name().to_str().and_then(|n| n.strip_suffix(".json")).and_then(parse_day)
                && day < today.saturating_sub(399) {
                tokio::fs::remove_file(entry.path()).await?;
            }
        }
        Ok(())
    }
}

fn difference(new: Option<u64>, old: Option<u64>) -> Option<i64> {
    i64::try_from(new?).ok()?.checked_sub(i64::try_from(old?).ok()?)
}

fn changes(snapshots: &[(u64, Snapshot)], task: &str, today: u64) -> (BTreeMap<String, Change>, Status) {
    let days: Vec<_> = snapshots.iter().filter(|(d, s)| *d >= today.saturating_sub(90) && *d <= today && s.tasks.contains_key(task)).collect();
    let since = days.first().map(|(d, _)| d * DAY);
    let status = Status { state: "unavailable".into(), since, days_collected: days.len() };
    let mut changes = BTreeMap::new();
    if days.len() < 2 { return (changes, status) }
    let old: BTreeMap<_, _> = days[0].1.tasks[task].iter().map(|c| (c.id.as_str(), c)).collect();
    for counter in &days.last().unwrap().1.tasks[task] {
        if let Some(before) = old.get(counter.id.as_str()) {
            changes.insert(counter.id.clone(), Change { downloads: difference(counter.downloads, before.downloads), likes: difference(counter.likes, before.likes) });
        }
    }
    (changes, status)
}

async fn detail(client: &SourceClient, id: &str) -> Result<Activity, SourceError> {
    if let Some(repo) = id.strip_prefix("hf:") {
        huggingface(&client.huggingface_model(repo).await?, now())
    } else if let Some(id) = id.strip_prefix("civitai:").and_then(|id| id.parse::<u64>().ok()) {
        let record = client.civitai_model(id).await?;
        let mut result = civitai(&record, now())?;
        result.item.downloads_total = result.item.downloads;
        result.item.downloads = None;
        Ok(result)
    } else {
        Err(SourceError::Invalid)
    }
}

async fn query(client: Option<&SourceClient>, store: &Path, task: &Task, window: &str, limit: usize) -> TrendingResponse {
    let mut result = TrendingResponse { task: task.id.into(), window: window.into(), items: Vec::new(), status: Status { state: "unavailable".into(), since: None, days_collected: 0 }, fetched_at: now(), sources: SourceStatus { huggingface: if client.is_some() { "off" } else { "error" }.into(), civitai: if client.is_none() && !task.civitai_types.is_empty() { "error" } else { "off" }.into() } };
    let today = result.fetched_at / DAY;
    let history = match SnapshotStore::new(store).read(today).await {
        Ok(snapshots) => {
            let (history, status) = changes(&snapshots, task.id, today);
            result.status = status;
            history
        }
        Err(_) => BTreeMap::new(),
    };
    if let Some(client) = client {
        let (items, sources) = activity(client, task, window, limit).await;
        result.status.state = if sources.huggingface == "ok" || ["ok", "no-token"].contains(&sources.civitai.as_str()) { "ok" } else { "unavailable" }.into();
        result.sources = sources;
        result.items = items.into_iter().map(|mut a| {
            a.item.change = history.get(&a.item.id).cloned().unwrap_or_default();
            a.item
        }).collect();
    }
    result
}

async fn take_snapshot(client: &SourceClient, store: &Path, today: u64) -> std::io::Result<()> {
    let storage = SnapshotStore::new(store);
    let day = day_name(today);
    match tokio::fs::try_exists(storage.root.join(format!("{day}.json"))).await? {
        true => return Ok(()),
        false if client.backing_off(false) || client.backing_off(true) => return Ok(()),
        false => (),
    }
    let top = client.source_config().trending_snapshot_top.clamp(1, 500);
    let mut tasks = BTreeMap::new();
    for task in TASKS {
        if client.backing_off(false) || client.backing_off(true) { return Ok(()) }
        let (items, sources) = activity(client, task, "snapshot", top).await;
        if sources.huggingface == "error" || sources.civitai == "error" { return Err(std::io::Error::other("could not read source data for the trending snapshot")) }
        let mut counters = Vec::new();
        for mut row in items {
            if row.item.source == "civitai" { row = detail(client, &row.item.id).await.map_err(|_| std::io::Error::other("could not read source data for the trending snapshot"))?; }
            counters.push(Counter { id: row.item.id, downloads: if row.item.source == "hf" { row.item.downloads } else { row.item.downloads_total }, likes: row.item.likes });
        }
        tasks.insert(task.id.into(), counters);
    }
    storage.write(&Snapshot { day, tasks }).await?;
    storage.prune(today).await
}

pub fn spawn_snapshots(state: &AppState) {
    let Some(client) = state.sources.clone().filter(|c| c.source_config().trending_snapshots) else { return };
    let store = store_dir(&state.manager);
    let client: Arc<SourceClient> = client;
    tokio::spawn(async move {
        loop {
            let wait = match take_snapshot(&client, &store, now() / DAY).await {
                Ok(()) => DAY,
                Err(error) => { tracing::warn!(%error, "could not save the trending snapshot"); SNAPSHOT_RETRY }
            };
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    });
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
    Json(query(state.sources.as_deref(), &store_dir(&state.manager), task, window, limit).await).into_response()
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
    use std::sync::Mutex;

    const HF: &str = include_str!("../tests/fixtures/trending-huggingface.sample.json");
    const CIV: &str = include_str!("../tests/fixtures/trending-civitai.sample.json");

    fn hf() -> Value { serde_json::from_str::<Value>(HF).unwrap()[0].clone() }
    fn civ() -> Value { serde_json::from_str::<Value>(CIV).unwrap()["items"][0].clone() }
    fn civ_detail() -> Value { serde_json::from_str::<Value>(CIV).unwrap()["detail"].clone() }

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
    fn recorded_payloads_keep_normalized_counts_and_earliest_release() {
        let at = timestamp("2026-10-17T00:00:00Z").unwrap();
        let row = huggingface(&hf(), at).unwrap();
        assert_eq!(row.item.id, "hf:abenzerps/Qwen-Image-2.1-Uncensored-Quantized");
        assert_eq!(row.item.source, "hf");
        assert_eq!(row.item.kind, "finetune");
        assert_eq!(row.item.maker.as_deref(), Some("abenzerps"));
        assert_eq!(row.item.downloads, Some(2571722));
        assert_eq!(row.item.downloads_total, Some(2571722));
        assert_eq!(row.item.momentum, Some(1.0));
        assert_eq!(row.item.trend_score, Some(422.0));
        assert_eq!(row.item.age_days, Some(26));
        let mut record = civ();
        record["modelVersions"].as_array_mut().unwrap().reverse();
        let row = civitai(&record, at).unwrap();
        assert_eq!(row.item.id, "civitai:934764");
        assert_eq!(row.item.url, "https://civitai.com/models/934764");
        assert_eq!(row.item.downloads, Some(253413));
        assert_eq!(row.item.likes, Some(11751));
        assert_eq!(row.item.age_days, Some(33));
        assert_eq!(row.updated_days, Some(20));
        assert_eq!(row.item.downloads_total, None);
        assert_eq!(row.item.momentum, None);
        assert!(row.item.thumbnail.as_ref().unwrap().ends_with("143880250.jpeg"));
        record["type"] = json!("LORA");
        assert_eq!(civitai(&record, at).unwrap().item.kind, "lora");
        assert!(huggingface(&json!({"id": "../bad"}), at).is_err());
        assert!(civitai(&json!({"name": "missing id"}), at).is_err());
        assert_eq!(huggingface(&json!({"id": "owner/base", "cardData": {"base_model": []}}), at).unwrap().item.kind, "base");
        assert_eq!(huggingface(&json!({"id": "owner/unknown"}), at).unwrap().item.kind, "other");
        assert_eq!(huggingface(&json!({"id": "owner/model", "tags": ["base_model:finetune:owner/base"]}), at).unwrap().item.kind, "finetune");
        assert_eq!(huggingface(&json!({"id": "owner/base", "cardData": {"base_model": "owner/base"}}), at).unwrap().item.kind, "base");
        let value = serde_json::to_value(row.item.clone()).unwrap();
        assert_eq!(value.as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(), ["id", "source", "name", "maker", "url", "kind", "downloads", "downloads_total", "momentum", "likes", "trend_score", "age_days", "change", "thumbnail"].into_iter().collect());
    }

    #[test]
    fn ranking_merges_deduplicates_and_uses_recency() {
        let at = timestamp("2026-10-17T00:00:00Z").unwrap();
        let mut older = hf();
        older["id"] = json!("owner/old");
        older["createdAt"] = json!("2020-01-01T00:00:00Z");
        older["lastModified"] = json!("2020-01-01T00:00:00Z");
        let mut fresh = older.clone();
        fresh["id"] = json!("owner/fresh");
        fresh["createdAt"] = json!("2026-10-17T00:00:00Z");
        fresh["lastModified"] = fresh["createdAt"].clone();
        let rows = ranked(vec![huggingface(&older, at).unwrap(), huggingface(&fresh, at).unwrap(), huggingface(&fresh, at).unwrap()], "now", 50);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item.id, "hf:owner/fresh");
        let rows = ranked(vec![civitai(&civ(), at).unwrap(), huggingface(&hf(), at).unwrap()], "snapshot", 12);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item.source, "hf");
        assert_eq!(ranked(rows, "snapshot", 1).len(), 1);
    }

    #[test]
    fn rising_rewards_momentum_and_new_includes_the_thirtieth_day() {
        let at = timestamp("2026-10-17T00:00:00Z").unwrap();
        let old = json!({"id": "owner/old", "createdAt": "2023-01-01T00:00:00Z", "downloads": 4270000, "downloadsAllTime": 127000000});
        let recent = json!({"id": "owner/recent", "createdAt": "2026-09-01T00:00:00Z", "downloads": 62000, "downloadsAllTime": 100000});
        let young = json!({"id": "owner/young", "createdAt": "2026-09-17T00:00:00Z", "downloads": 5000, "downloadsAllTime": 5000});
        let missing = json!({"id": "owner/missing", "createdAt": "2020-01-01T00:00:00Z", "downloads": 10000});
        let rows = || [&old, &young, &recent, &missing].into_iter().map(|v| huggingface(v, at).unwrap()).collect();
        let rising = ranked(rows(), "rising", 50);
        assert_eq!(rising.iter().map(|a| a.item.id.as_str()).collect::<Vec<_>>(), ["hf:owner/recent", "hf:owner/old"]);
        let new = ranked(rows(), "new", 50);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].item.id, "hf:owner/young");
        assert_eq!(new[0].item.age_days, Some(30));
        assert_eq!(momentum(Some(200), Some(100)), Some(1.0));
        assert_eq!(momentum(Some(0), Some(100)), Some(0.0));
        assert_eq!(momentum(Some(0), Some(0)), None);
        assert_eq!(momentum(None, Some(100)), None);
        assert_eq!(momentum(Some(100), None), None);
    }

    #[test]
    fn new_sorts_unknown_downloads_last_and_breaks_ties_by_id() {
        let at = timestamp("2026-10-17T00:00:00Z").unwrap();
        let rows = ["z", "b", "a"].map(|id| huggingface(&json!({"id": format!("owner/{id}"), "createdAt": "2026-10-01T00:00:00Z", "downloads": if id == "z" { None } else { Some(100) }}), at).unwrap());
        let new = ranked(rows.into(), "new", 50);
        assert_eq!(new.iter().map(|a| a.item.id.as_str()).collect::<Vec<_>>(), ["hf:owner/a", "hf:owner/b", "hf:owner/z"]);
    }

    fn snapshot(day: u64, downloads: Option<u64>, likes: u64) -> Snapshot {
        Snapshot { day: day_name(day), tasks: [("make-picture".into(), vec![Counter { id: "hf:owner/model".into(), downloads, likes: Some(likes) }])].into_iter().collect() }
    }

    #[tokio::test]
    async fn snapshot_writes_are_atomic_and_pruning_keeps_400_days() {
        let dir = tempfile::tempdir().unwrap();
        let store = SnapshotStore::new(dir.path());
        let today = parse_day("2026-10-17").unwrap();
        store.write(&snapshot(today, Some(100), 5)).await.unwrap();
        assert_eq!(std::fs::read_dir(&store.root).unwrap().count(), 1);
        let bytes = tokio::fs::read(store.root.join(format!("{}.json", day_name(today)))).await.unwrap();
        assert_eq!(serde_json::from_slice::<Snapshot>(&bytes).unwrap().tasks["make-picture"][0].downloads, Some(100));
        store.write(&snapshot(today - 400, Some(1), 1)).await.unwrap();
        store.write(&snapshot(today - 399, Some(2), 1)).await.unwrap();
        tokio::fs::write(store.root.join("unrelated.json"), b"keep").await.unwrap();
        store.prune(today).await.unwrap();
        assert!(!store.root.join(format!("{}.json", day_name(today - 400))).exists());
        assert!(store.root.join(format!("{}.json", day_name(today - 399))).exists());
        assert!(store.root.join("unrelated.json").exists());
        store.write(&snapshot(today - 91, Some(5), 1)).await.unwrap();
        store.write(&snapshot(today - 90, Some(10), 2)).await.unwrap();
        store.write(&snapshot(today + 1, Some(500), 9)).await.unwrap();
        let rows = store.read(today).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), vec![today - 90, today]);
        let (changes, status) = changes(&rows, "make-picture", today);
        assert_eq!(status.state, "unavailable");
        assert_eq!(status.days_collected, 2);
        assert_eq!(status.since, Some((today - 90) * DAY));
        assert_eq!(changes["hf:owner/model"], Change { downloads: Some(90), likes: Some(3) });
        let blocked = store.root.join(format!("{}.json", day_name(today + 2)));
        tokio::fs::create_dir(&blocked).await.unwrap();
        assert!(store.write(&snapshot(today + 2, Some(200), 6)).await.is_err());
        assert!(std::fs::read_dir(&store.root).unwrap().all(|e| e.unwrap().path().extension().unwrap() != "tmp"));
    }

    #[test]
    fn changes_need_two_observations_and_preserve_missing_counters() {
        let today = 20000;
        let (items, status) = changes(&[], "make-picture", today);
        assert!(items.is_empty());
        assert_eq!((status.state.as_str(), status.days_collected, status.since), ("unavailable", 0, None));
        let mut rows = vec![(today - 10, snapshot(today - 10, Some(100), 20))];
        assert!(changes(&rows, "make-picture", today).0.is_empty());
        rows.push((today, snapshot(today, Some(90), 22)));
        let (items, status) = changes(&rows, "make-picture", today);
        assert_eq!(status.state, "unavailable");
        assert_eq!(items["hf:owner/model"].downloads, Some(-10));
        rows[1].1.tasks.get_mut("make-picture").unwrap()[0].downloads = None;
        assert_eq!(changes(&rows, "make-picture", today).0["hf:owner/model"].downloads, None);
        assert!(changes(&rows, "make-video", today).0.is_empty());
    }

    #[test]
    fn utc_days_round_trip_across_leap_years_and_offsets() {
        for day in ["1970-01-01", "2000-02-29", "2026-10-17", "2100-03-01"] {
            assert_eq!(day_name(parse_day(day).unwrap()), day);
        }
        assert!(parse_day("2100-02-29").is_none());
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

    #[derive(Default)]
    struct Mock {
        calls: Mutex<Vec<(Uri, bool)>>,
        fail_hf: std::sync::atomic::AtomicBool,
        fail_civ: std::sync::atomic::AtomicBool,
        backoff_hf: std::sync::atomic::AtomicBool,
        hf_rows: Mutex<Option<Vec<Value>>>,
        hf_trending_rows: Mutex<Option<Vec<Value>>>,
        civ_rows: Mutex<Option<Vec<Value>>>,
        civ_week_rows: Mutex<Option<Vec<Value>>>,
        civ_new_rows: Mutex<Option<Vec<Value>>>,
        fail_details: Mutex<BTreeSet<u64>>,
        active_details: std::sync::atomic::AtomicUsize,
        peak_details: std::sync::atomic::AtomicUsize,
    }

    async fn mock_source(State(mock): State<Arc<Mock>>, OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Response {
        use std::sync::atomic::Ordering;
        mock.calls.lock().unwrap().push((uri.clone(), headers.contains_key("authorization")));
        let civitai = uri.path().starts_with("/api/v1/");
        if !civitai && mock.backoff_hf.load(Ordering::Relaxed) {
            return (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "60")]).into_response();
        }
        if if civitai { mock.fail_civ.load(Ordering::Relaxed) } else { mock.fail_hf.load(Ordering::Relaxed) } {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let value = if uri.path() == "/api/models" {
            let trending = uri.query().is_some_and(|q| q.contains("sort=trendingScore"));
            let rows = if trending { &mock.hf_trending_rows } else { &mock.hf_rows };
            json!(rows.lock().unwrap().clone().unwrap_or_else(|| vec![hf()]))
        } else if uri.path() == "/api/v1/models" {
            let newest = uri.query().is_some_and(|q| q.contains("sort=Newest"));
            let weekly = uri.query().is_some_and(|q| q.contains("period=Week"));
            let rows = if newest { &mock.civ_new_rows } else if weekly { &mock.civ_week_rows } else { &mock.civ_rows };
            json!({"items": rows.lock().unwrap().clone().unwrap_or_else(|| vec![civ()])})
        } else if civitai {
            let id = uri.path().rsplit('/').next().unwrap().parse::<u64>().unwrap();
            let active = mock.active_details.fetch_add(1, Ordering::Relaxed) + 1;
            mock.peak_details.fetch_max(active, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(10)).await;
            mock.active_details.fetch_sub(1, Ordering::Relaxed);
            if mock.fail_details.lock().unwrap().contains(&id) { return StatusCode::INTERNAL_SERVER_ERROR.into_response() }
            let mut row = civ_detail();
            row["id"] = json!(id);
            row
        } else {
            json!({"id": "owner/model", "downloadsAllTime": 100, "downloads": 10})
        };
        Json(value).into_response()
    }

    async fn mock_server() -> (String, Arc<Mock>, tokio::task::JoinHandle<()>) {
        let mock = Arc::new(Mock::default());
        let app = axum::Router::new().fallback(get(mock_source)).with_state(mock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, mock, server)
    }

    fn client(dir: &Path, origin: &str) -> SourceClient {
        configured_client(dir, origin, SourceConfig { trending_cache_ttl_secs: 0, civitai_token_env: "COGITATOR_TRENDING_TEST_UNUSED_TOKEN".into(), ..SourceConfig::default() })
    }

    fn configured_client(dir: &Path, origin: &str, config: SourceConfig) -> SourceClient {
        let mut client = SourceClient::new(dir.join("cache"), config).unwrap().with_endpoints(origin, origin);
        client.clear_test_token();
        client
    }

    #[tokio::test]
    async fn queries_normalize_recorded_counts_and_keep_period_likes() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, _, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        let current = query(Some(&client), dir.path(), &TASKS[0], "now", 12).await;
        let hf = current.items.iter().find(|row| row.source == "hf").unwrap();
        assert_eq!((hf.downloads, hf.downloads_total, hf.momentum), (Some(2571722), Some(2571722), Some(1.0)));
        assert_eq!(hf.likes, Some(4494));
        let civ = current.items.iter().find(|row| row.source == "civitai").unwrap();
        assert_eq!((civ.downloads, civ.downloads_total, civ.momentum), (Some(253413), None, None));
        assert_eq!(civ.likes, Some(11751));
        let rising = query(Some(&client), dir.path(), &TASKS[0], "rising", 12).await;
        let civ = rising.items.iter().find(|row| row.source == "civitai").unwrap();
        assert_eq!((civ.downloads, civ.downloads_total, civ.momentum), (Some(253413), Some(1000000), Some(0.253413)));
        assert_eq!(civ.likes, Some(11751));
        assert_eq!(civ.age_days, Some(now().saturating_sub(timestamp("2026-09-13T10:59:53.339Z").unwrap()) / DAY));
        server.abort();
    }

    #[tokio::test]
    async fn now_keeps_weekly_signal_when_month_count_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut row = civ();
        row["id"] = json!(42);
        *mock.civ_week_rows.lock().unwrap() = Some(vec![row]);
        let client = client(dir.path(), &origin);
        let (mut rows, _) = activity(&client, &TASKS[0], "now", 12).await;
        let row = rows.iter_mut().find(|row| row.item.source == "civitai").unwrap();
        assert_eq!(row.item.id, "civitai:42");
        assert_eq!(row.item.downloads, None);
        let before = score(row);
        row.item.downloads = Some(10000000);
        assert_eq!(score(row), before);
        server.abort();
    }

    #[tokio::test]
    async fn rising_enriches_only_forty_candidates_with_four_concurrent_lookups() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let rows = (1..=45).map(|id| {
            let mut row = civ();
            row["id"] = json!(id);
            row["stats"]["downloadCount"] = json!(id * 1000);
            row
        }).collect();
        *mock.civ_rows.lock().unwrap() = Some(rows);
        mock.fail_details.lock().unwrap().insert(45);
        let config = SourceConfig { source_concurrency: 8, trending_cache_ttl_secs: 0, source_cache_ttl_secs: 0, ..SourceConfig::default() };
        let client = configured_client(dir.path(), &origin, config);
        let result = query(Some(&client), dir.path(), &TASKS[0], "rising", 50).await;
        assert_eq!(result.sources.civitai, "no-token");
        assert_eq!(result.items.len(), 39);
        assert_eq!(result.items[0].id, "civitai:44");
        let calls = mock.calls.lock().unwrap().clone();
        let ids = calls.iter().filter_map(|(uri, _)| uri.path().strip_prefix("/api/v1/models/")?.parse::<u64>().ok()).collect::<BTreeSet<_>>();
        assert_eq!(ids, (6..=45).collect());
        assert_eq!(mock.peak_details.load(Ordering::Relaxed), 4);
        assert!(calls.iter().filter(|(uri, _)| uri.query().is_some()).all(|(uri, _)| uri.query().unwrap().contains("limit=100")));
        *mock.fail_details.lock().unwrap() = (6..=45).collect();
        let result = query(Some(&client), dir.path(), &TASKS[0], "rising", 50).await;
        assert_eq!(result.sources.civitai, "error");
        assert_eq!(result.status.state, "ok");
        assert!(result.items.is_empty());
        mock.fail_hf.store(true, Ordering::Relaxed);
        assert_eq!(query(Some(&client), dir.path(), &TASKS[0], "rising", 50).await.status.state, "unavailable");
        server.abort();
    }

    #[tokio::test]
    async fn new_unions_download_and_trending_pools_with_newest_civitai() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut fresh = civ();
        fresh["id"] = json!(42);
        fresh["modelVersions"] = json!([{"publishedAt": day_name(now() / DAY) + "T00:00:00Z"}]);
        *mock.civ_new_rows.lock().unwrap() = Some(vec![fresh]);
        let mut fresh = hf();
        fresh["id"] = json!("owner/trending-only");
        *mock.hf_trending_rows.lock().unwrap() = Some(vec![fresh]);
        let client = client(dir.path(), &origin);
        let result = query(Some(&client), dir.path(), &TASKS[0], "new", 12).await;
        assert_eq!(result.items.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), [format!("hf:{}", hf()["id"].as_str().unwrap()), "hf:owner/trending-only".into(), "civitai:42".into()]);
        let calls = mock.calls.lock().unwrap().clone();
        let queries = calls.iter().filter_map(|(uri, _)| uri.query()).collect::<Vec<_>>();
        assert_eq!(queries.len(), 4);
        assert!(queries.iter().any(|q| q.contains("sort=downloads")));
        assert!(queries.iter().any(|q| q.contains("sort=trendingScore")));
        assert!(queries.iter().any(|q| q.contains("sort=Newest") && q.contains("period=Month")));
        assert!(queries.iter().all(|q| q.contains("limit=100")));
        server.abort();
    }

    #[tokio::test]
    async fn backoff_skips_snapshots_without_blocking_the_other_source() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        mock.backoff_hf.store(true, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, "month", 12).await.is_err());
        assert!(client.backing_off(false));
        assert!(!client.backing_off(true));
        let calls = mock.calls.lock().unwrap().len();
        take_snapshot(&client, dir.path(), now() / DAY).await.unwrap();
        assert_eq!(mock.calls.lock().unwrap().len(), calls);
        assert!(!SnapshotStore::new(dir.path()).root.exists());
        assert!(client.trending_query("text-to-image", false, "month", 12).await.is_err());
        assert_eq!(mock.calls.lock().unwrap().len(), calls);
        assert!(client.trending_query("Checkpoint", true, "month", 12).await.is_ok());
        server.abort();
    }

    #[tokio::test]
    async fn trending_cache_survives_restart_and_limits_are_capped() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let config = SourceConfig { trending_cache_ttl_secs: u64::MAX, trending_snapshot_top: usize::MAX, ..SourceConfig::default() };
        let client = configured_client(dir.path(), &origin, config.clone());
        assert_eq!(client.trending_query("text-to-image", false, "month", 1000).await.unwrap().len(), 1);
        assert!(mock.calls.lock().unwrap()[0].0.query().unwrap().contains("limit=500"));
        let cache_path = std::fs::read_dir(dir.path().join("cache")).unwrap().next().unwrap().unwrap().path();
        let mut cached: Value = serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
        cached["fetched_at"] = json!(now() - 86401);
        std::fs::write(&cache_path, serde_json::to_vec(&cached).unwrap()).unwrap();
        mock.fail_hf.store(true, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, "month", 500).await.is_err());
        mock.fail_hf.store(false, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, "month", 500).await.is_ok());
        let calls = mock.calls.lock().unwrap().len();
        drop(client);
        let restarted = configured_client(dir.path(), &origin, config);
        assert!(restarted.trending_query("text-to-image", false, "month", 500).await.is_ok());
        assert_eq!(mock.calls.lock().unwrap().len(), calls);
        take_snapshot(&restarted, dir.path(), now() / DAY).await.unwrap();
        assert!(mock.calls.lock().unwrap().iter().filter(|(u, _)| u.query().is_some()).all(|(u, _)| u.query().unwrap().contains("limit=500")));
        server.abort();
    }

    #[tokio::test]
    async fn queries_use_correct_parameters_and_degrade_one_source() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        let result = query(Some(&client), dir.path(), &TASKS[0], "now", 12).await;
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].source, "civitai");
        assert_eq!(result.status.state, "ok");
        assert_eq!(result.sources.civitai, "no-token");
        let calls = mock.calls.lock().unwrap().clone();
        assert!(calls.iter().all(|(_, auth)| !auth));
        assert!(calls[0].0.query().unwrap().contains("sort=trendingScore"));
        assert!(calls[0].0.query().unwrap().contains("expand%5B%5D=downloadsAllTime"));
        assert!(calls[1].0.query().unwrap().contains("period=Week"));
        mock.fail_hf.store(true, Ordering::Relaxed);
        let result = query(Some(&client), dir.path(), &TASKS[0], "rising", 12).await;
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.sources.huggingface, "error");
        assert_eq!(result.sources.civitai, "no-token");
        assert!(mock.calls.lock().unwrap().iter().any(|(uri, _)| uri.query().is_some_and(|q| q.contains("period=Month"))));
        mock.fail_civ.store(true, Ordering::Relaxed);
        assert_eq!(query(Some(&client), dir.path(), &TASKS[0], "rising", 12).await.status.state, "unavailable");
        mock.fail_hf.store(false, Ordering::Relaxed);
        let before = mock.calls.lock().unwrap().len();
        assert_eq!(query(Some(&client), dir.path(), &TASKS[1], "rising", 12).await.sources.civitai, "off");
        assert_eq!(mock.calls.lock().unwrap().len() - before, 1);
        server.abort();
    }

    #[tokio::test]
    async fn snapshots_skip_existing_day_and_all_windows_show_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let mut record = hf();
        record["downloadsAllTime"] = json!(9000000);
        *mock.hf_rows.lock().unwrap() = Some(vec![record]);
        let client = client(dir.path(), &origin);
        let today = now() / DAY;
        take_snapshot(&client, dir.path(), today).await.unwrap();
        let count = mock.calls.lock().unwrap().len();
        take_snapshot(&client, dir.path(), today).await.unwrap();
        assert_eq!(mock.calls.lock().unwrap().len(), count);
        let rows = SnapshotStore::new(dir.path()).read(today).await.unwrap();
        assert_eq!(rows[0].1.tasks.len(), 10);
        assert_eq!(rows[0].1.tasks["make-picture"][0].downloads, Some(2571722));
        assert_eq!(rows[0].1.tasks["make-picture"][1].downloads, Some(1000000));
        let result = query(Some(&client), dir.path(), &TASKS[0], "now", 12).await;
        assert_eq!(result.status.state, "ok");
        assert_eq!(result.status.days_collected, 1);
        assert!(result.items.iter().all(|i| i.change == Change::default()));
        let store = SnapshotStore::new(dir.path());
        let mut first = snapshot(today - 10, Some(10), 1);
        let mut last = snapshot(today, Some(100), 5);
        let ids = [format!("hf:{}", hf()["id"].as_str().unwrap()), "civitai:934764".into()];
        first.tasks.insert("make-picture".into(), ids.iter().map(|id| Counter { id: id.clone(), downloads: Some(10), likes: Some(1) }).collect());
        last.tasks.insert("make-picture".into(), ids.iter().map(|id| Counter { id: id.clone(), downloads: Some(100), likes: Some(5) }).collect());
        store.write(&first).await.unwrap();
        store.write(&last).await.unwrap();
        for window in ["now", "rising", "new"] {
            let result = query(Some(&client), dir.path(), &TASKS[0], window, 12).await;
            assert_eq!(result.status.state, "ok");
            assert_eq!(result.status.days_collected, 2);
            assert!(!result.items.is_empty());
            assert!(result.items.iter().all(|i| i.change == Change { downloads: Some(90), likes: Some(4) }));
            assert!(result.items.iter().all(|i| i.downloads.is_some()));
        }
        let unavailable = query(None, dir.path(), &TASKS[0], "now", 12).await;
        assert_eq!(unavailable.status.state, "unavailable");
        assert_eq!(unavailable.status.days_collected, 2);
        tokio::fs::write(store.root.join(format!("{}.json", day_name(today))), b"{").await.unwrap();
        let result = query(Some(&client), dir.path(), &TASKS[0], "now", 12).await;
        assert_eq!(result.status.state, "ok");
        assert_eq!(result.status.days_collected, 0);
        assert_eq!(result.status.since, None);
        assert!(result.items.iter().all(|i| i.change == Change::default()));
        server.abort();
    }

    #[tokio::test]
    async fn three_routes_use_gateway_auth_and_validate_queries() {
        use cogitator_core::keys::{KeyStore, Scope};
        let dir = tempfile::tempdir().unwrap();
        let (origin, _, source_server) = mock_server().await;
        let mut config: cogitator_core::config::Config = toml::from_str("data_dir = '.'").unwrap();
        config.data_dir = dir.path().to_path_buf();
        let manager = Manager::new(&config);
        assert_eq!(store_dir(&manager), dir.path().join("media").join("models"));
        let keys_path = dir.path().join("keys.json");
        let mut keys = KeyStore::open(&keys_path).unwrap();
        let key = keys.create("trending", Scope::Infer).unwrap();
        let mut state = crate::gateway::app_state(manager, keys_path).unwrap();
        state.sources = Some(Arc::new(client(dir.path(), &origin)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1/media", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, crate::gateway::router(state)).await.unwrap() });
        let http = reqwest::Client::new();
        for route in ["tasks", "trending?task=make-picture&window=now", "trending?task=make-picture&window=rising", "trending?task=make-picture&window=new", "picks"] {
            assert_eq!(http.get(format!("{base}/{route}")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
            let response = http.get(format!("{base}/{route}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let value: Value = response.json().await.unwrap();
            if route == "tasks" { assert_eq!(value["tasks"].as_array().unwrap().len(), 10); }
            if route == "picks" { assert_eq!(value, json!({"version": 1, "updated": null, "tasks": {}})); }
        }
        for query in ["", "?task=make-picture&window=30d", "?task=make-picture&window=90d", "?task=unknown", "?task=make-picture&window=year", "?task=make-picture&limit=0", "?task=make-picture&limit=51", "?task=make-picture&limit=bad"] {
            let response = http.get(format!("{base}/trending{query}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let error = response.json::<Value>().await.unwrap();
            assert_eq!(error["error"]["code"], "source_error");
            assert_eq!(error["error"]["message"], "This trending query is invalid. It needs a listed task, a window (now, rising, or new), and a limit from 1 to 50.");
        }
        let picks_dir = dir.path().join("media").join("models");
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
    fn configured_store_applies_to_trending_and_picks() {
        let dir = tempfile::tempdir().unwrap();
        let config: cogitator_core::config::Config = serde_json::from_value(json!({"data_dir": dir.path(), "media": {"comfyui_dir": dir.path().join("unused"), "store_dir": dir.path().join("chosen-store")}})).unwrap();
        let manager = Manager::new(&config);
        assert_eq!(store_dir(&manager), dir.path().join("chosen-store"));
        assert_eq!(SnapshotStore::new(&store_dir(&manager)).root, dir.path().join("chosen-store").join("trending").join("snapshots"));
    }
}
