//! Task activity, daily cumulative counters, and locally curated picks.

use crate::gateway::AppState;
use crate::manager::Manager;
use crate::sources::{SourceClient, SourceError, SourceStatus};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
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
    cumulative: Option<u64>,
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

fn huggingface(record: &Value, at: u64) -> Result<Activity, SourceError> {
    let variant = crate::sources::normalize_huggingface(record, None, "")?;
    let relation = record["cardData"]["base_model_relation"].as_str();
    let carries_base = record["cardData"].get("base_model").is_some() || record.get("base_model").is_some() || variant.tags.iter().any(|t| t.starts_with("base_model:"));
    let derivative = variant.base.as_deref().is_some_and(|base| Some(base) != record["id"].as_str()) || record["base_model"].as_str().is_some_and(|base| Some(base) != record["id"].as_str()) || record["base_model"].as_array().is_some_and(|parents| parents.iter().filter_map(Value::as_str).any(|base| Some(base) != record["id"].as_str())) || relation.is_some_and(|r| ["finetune", "merge", "adapter", "quantized"].contains(&r)) || variant.tags.iter().any(|t| ["finetune", "merge", "adapter", "quantized"].iter().any(|r| t.starts_with(&format!("base_model:{r}:"))));
    let kind = if derivative { "finetune" } else if carries_base || relation == Some("base") { "base" } else { "other" };
    Ok(Activity {
        cumulative: record["downloadsAllTime"].as_u64(),
        updated_days: age(record["lastModified"].as_str(), at),
        item: Item { id: variant.id, source: "hf".into(), name: variant.name, maker: variant.maker, url: variant.url, kind: kind.into(), downloads: variant.downloads, likes: variant.likes, trend_score: record["trendingScore"].as_f64().filter(|n| n.is_finite()), age_days: age(record["createdAt"].as_str(), at), change: Change::default(), thumbnail: None },
    })
}

fn civitai(record: &Value, at: u64) -> Result<Activity, SourceError> {
    let id = record["id"].as_u64().ok_or(SourceError::Data)?;
    let name = string(record, "name").ok_or(SourceError::Data)?;
    let newest = record["modelVersions"].as_array().into_iter().flatten().max_by_key(|v| v["publishedAt"].as_str().and_then(timestamp));
    let created = newest.and_then(|v| v["publishedAt"].as_str());
    Ok(Activity {
        cumulative: None,
        updated_days: age(created, at),
        item: Item { id: format!("civitai:{id}"), source: "civitai".into(), name, maker: string(&record["creator"], "username"), url: format!("https://civitai.com/models/{id}"), kind: if record["type"].as_str() == Some("LORA") { "lora" } else { "other" }.into(), downloads: record["stats"]["downloadCount"].as_u64(), likes: record["stats"]["thumbsUpCount"].as_u64(), trend_score: None, age_days: age(created, at), change: Change::default(), thumbnail: newest.and_then(|v| v["images"].as_array()?.first()).and_then(|v| string(v, "url")) },
    })
}

fn score(activity: &Activity) -> f64 {
    let item = &activity.item;
    let signal = if item.source == "hf" { item.trend_score.unwrap_or(0.0).max(0.0).ln_1p() } else { (item.downloads.unwrap_or(0) as f64).ln_1p() };
    signal + activity.updated_days.map_or(0.0, |d| 2.0 / (1.0 + d as f64 / 7.0)) + item.age_days.map_or(0.0, |d| 1.0 / (1.0 + d as f64 / 30.0))
}

fn ranked(items: Vec<Activity>, monthly: bool, limit: usize) -> Vec<Activity> {
    let mut unique = BTreeMap::new();
    for item in items {
        unique.entry(item.item.id.clone()).or_insert(item);
    }
    let mut items: Vec<Activity> = unique.into_values().collect();
    items.sort_by(|a, b| {
        if monthly { b.item.downloads.cmp(&a.item.downloads) } else { score(b).total_cmp(&score(a)) }.then_with(|| a.item.id.cmp(&b.item.id))
    });
    items.truncate(limit);
    items
}

async fn activity(client: &SourceClient, task: &Task, monthly: bool, limit: usize) -> (Vec<Activity>, SourceStatus) {
    let mut items = Vec::new();
    let mut sources = SourceStatus { huggingface: "off".into(), civitai: "off".into() };
    let at = now();
    for (civ, tags) in [(false, task.hf_pipeline_tags), (true, task.civitai_types)] {
        if tags.is_empty() { continue }
        let mut ok = true;
        for tag in tags {
            match client.trending_query(tag, civ, monthly, limit).await {
                Ok(rows) => for row in rows {
                    match if civ { civitai(&row, at) } else { huggingface(&row, at) } {
                        Ok(item) => items.push(item),
                        Err(_) => ok = false,
                    }
                },
                Err(_) => ok = false,
            }
        }
        let status = if !ok { "error" } else if civ { client.civitai_status() } else { "ok" };
        if civ { sources.civitai = status.into(); } else { sources.huggingface = status.into(); }
    }
    (ranked(items, monthly, limit), sources)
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
    let span = days.first().zip(days.last()).map_or(0, |(first, last)| last.0.saturating_sub(first.0));
    let status = Status { state: if days.len() >= 2 && span >= 90 { "ok" } else { "collecting" }.into(), since, days_collected: days.len() };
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
        if client.backing_off(false) { return Err(SourceError::Request) }
        huggingface(&client.huggingface_model(repo).await?, now())
    } else if let Some(id) = id.strip_prefix("civitai:").and_then(|id| id.parse::<u64>().ok()) {
        if client.backing_off(true) { return Err(SourceError::Request) }
        let record = client.civitai_model(id).await?;
        let mut result = civitai(&record, now())?;
        result.cumulative = result.item.downloads;
        Ok(result)
    } else {
        Err(SourceError::Invalid)
    }
}

async fn query(client: Option<&SourceClient>, store: &Path, task: &Task, window: &str, limit: usize) -> TrendingResponse {
    let mut result = TrendingResponse { task: task.id.into(), window: window.into(), items: Vec::new(), status: Status { state: "unavailable".into(), since: None, days_collected: 0 }, fetched_at: now(), sources: SourceStatus { huggingface: if client.is_some() { "off" } else { "error" }.into(), civitai: if client.is_none() && !task.civitai_types.is_empty() { "error" } else { "off" }.into() } };
    if window == "90d" {
        let today = result.fetched_at / DAY;
        let Ok(snapshots) = SnapshotStore::new(store).read(today).await else { return result };
        let (changes, status) = changes(&snapshots, task.id, today);
        result.status = status;
        let mut ordered: Vec<_> = changes.into_iter().filter(|(_, c)| c.downloads.is_some()).collect();
        ordered.sort_by(|a, b| b.1.downloads.cmp(&a.1.downloads).then_with(|| a.0.cmp(&b.0)));
        if let Some(client) = client {
            for (id, change) in ordered.into_iter().take(limit) {
                let civ = id.starts_with("civitai:");
                let status = if civ { &mut result.sources.civitai } else { &mut result.sources.huggingface };
                match detail(client, &id).await {
                    Ok(mut row) => {
                        row.item.change = change;
                        // Snapshot deltas describe the period; detail counters have a different scope.
                        row.item.downloads = None;
                        if *status != "error" { *status = if civ { client.civitai_status() } else { "ok" }.into(); }
                        result.items.push(row.item);
                    }
                    Err(_) => *status = "error".into(),
                }
            }
        }
        if result.items.is_empty() && (result.sources.huggingface == "error" || result.sources.civitai == "error") { result.status.state = "unavailable".into(); }
    } else if let Some(client) = client {
        let (items, sources) = activity(client, task, window == "30d", limit).await;
        result.status.state = if sources.huggingface == "ok" || ["ok", "no-token"].contains(&sources.civitai.as_str()) { "ok" } else { "unavailable" }.into();
        result.sources = sources;
        result.items = items.into_iter().map(|a| a.item).collect();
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
        let (items, sources) = activity(client, task, true, top).await;
        if sources.huggingface == "error" || sources.civitai == "error" { return Err(std::io::Error::other("could not read source data for the trending snapshot")) }
        let mut counters = Vec::new();
        for mut row in items {
            if row.item.source == "civitai" { row = detail(client, &row.item.id).await.map_err(|_| std::io::Error::other("could not read source data for the trending snapshot"))?; }
            counters.push(Counter { id: row.item.id, downloads: row.cumulative, likes: row.item.likes });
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
    if !["now", "30d", "90d"].contains(&window) { return invalid_query() }
    Json(query(state.sources.as_deref(), &store_dir(&state.manager), task, window, limit).await).into_response()
}

fn invalid_query() -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": {"message": "This trending query is invalid. Send a listed task, a window of now, 30d, or 90d, and a limit from 1 to 50.", "code": "source_error"}}))).into_response()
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
    fn recorded_payloads_keep_identity_counts_and_newest_version() {
        let at = timestamp("2026-10-17T00:00:00Z").unwrap();
        let row = huggingface(&hf(), at).unwrap();
        assert_eq!(row.item.id, "hf:abenzerps/Qwen-Image-2.1-Uncensored-Quantized");
        assert_eq!(row.item.source, "hf");
        assert_eq!(row.item.kind, "finetune");
        assert_eq!(row.item.maker.as_deref(), Some("abenzerps"));
        assert_eq!(row.item.downloads, Some(2571722));
        assert_eq!(row.cumulative, Some(2571722));
        assert_eq!(row.item.trend_score, Some(422.0));
        assert_eq!(row.item.age_days, Some(26));
        let mut record = civ();
        record["modelVersions"].as_array_mut().unwrap().reverse();
        let row = civitai(&record, at).unwrap();
        assert_eq!(row.item.id, "civitai:934764");
        assert_eq!(row.item.url, "https://civitai.com/models/934764");
        assert_eq!(row.item.downloads, Some(253413));
        assert_eq!(row.item.likes, Some(11751));
        assert_eq!(row.item.age_days, Some(20));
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
        assert_eq!(value.as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(), ["id", "source", "name", "maker", "url", "kind", "downloads", "likes", "trend_score", "age_days", "change", "thumbnail"].into_iter().collect());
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
        let rows = ranked(vec![huggingface(&older, at).unwrap(), huggingface(&fresh, at).unwrap(), huggingface(&fresh, at).unwrap()], false, 50);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item.id, "hf:owner/fresh");
        let rows = ranked(vec![civitai(&civ(), at).unwrap(), huggingface(&hf(), at).unwrap()], true, 12);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item.source, "hf");
        assert_eq!(ranked(rows, true, 1).len(), 1);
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
        assert_eq!(status.state, "ok");
        assert_eq!(status.days_collected, 2);
        assert_eq!(status.since, Some((today - 90) * DAY));
        assert_eq!(changes["hf:owner/model"], Change { downloads: Some(90), likes: Some(3) });
        let blocked = store.root.join(format!("{}.json", day_name(today + 2)));
        tokio::fs::create_dir(&blocked).await.unwrap();
        assert!(store.write(&snapshot(today + 2, Some(200), 6)).await.is_err());
        assert!(std::fs::read_dir(&store.root).unwrap().all(|e| e.unwrap().path().extension().unwrap() != "tmp"));
    }

    #[test]
    fn collecting_needs_two_observations_and_preserves_missing_counters() {
        let today = 20000;
        let (items, status) = changes(&[], "make-picture", today);
        assert!(items.is_empty());
        assert_eq!((status.state.as_str(), status.days_collected, status.since), ("collecting", 0, None));
        let mut rows = vec![(today - 10, snapshot(today - 10, Some(100), 20))];
        assert!(changes(&rows, "make-picture", today).0.is_empty());
        rows.push((today, snapshot(today, Some(90), 22)));
        let (items, status) = changes(&rows, "make-picture", today);
        assert_eq!(status.state, "collecting");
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
        let value = if uri.path() == "/api/models" { json!([hf()]) } else if uri.path() == "/api/v1/models" { json!({"items": [civ()]}) } else if civitai { civ() } else { json!({"id": "owner/model", "downloadsAllTime": 100, "downloads": 10}) };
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
    async fn backoff_skips_snapshots_without_blocking_the_other_source() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        mock.backoff_hf.store(true, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, true, 12).await.is_err());
        assert!(client.backing_off(false));
        assert!(!client.backing_off(true));
        let calls = mock.calls.lock().unwrap().len();
        take_snapshot(&client, dir.path(), now() / DAY).await.unwrap();
        assert_eq!(mock.calls.lock().unwrap().len(), calls);
        assert!(!SnapshotStore::new(dir.path()).root.exists());
        assert!(client.trending_query("text-to-image", false, true, 12).await.is_err());
        assert_eq!(mock.calls.lock().unwrap().len(), calls);
        assert!(client.trending_query("Checkpoint", true, true, 12).await.is_ok());
        server.abort();
    }

    #[tokio::test]
    async fn trending_cache_survives_restart_and_limits_are_capped() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let config = SourceConfig { trending_cache_ttl_secs: u64::MAX, trending_snapshot_top: usize::MAX, ..SourceConfig::default() };
        let client = configured_client(dir.path(), &origin, config.clone());
        assert_eq!(client.trending_query("text-to-image", false, true, 1000).await.unwrap().len(), 1);
        assert!(mock.calls.lock().unwrap()[0].0.query().unwrap().contains("limit=500"));
        let cache_path = std::fs::read_dir(dir.path().join("cache")).unwrap().next().unwrap().unwrap().path();
        let mut cached: Value = serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
        cached["fetched_at"] = json!(now() - 86401);
        std::fs::write(&cache_path, serde_json::to_vec(&cached).unwrap()).unwrap();
        mock.fail_hf.store(true, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, true, 500).await.is_err());
        mock.fail_hf.store(false, Ordering::Relaxed);
        assert!(client.trending_query("text-to-image", false, true, 500).await.is_ok());
        let calls = mock.calls.lock().unwrap().len();
        drop(client);
        let restarted = configured_client(dir.path(), &origin, config);
        assert!(restarted.trending_query("text-to-image", false, true, 500).await.is_ok());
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
        let result = query(Some(&client), dir.path(), &TASKS[0], "30d", 12).await;
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.sources.huggingface, "error");
        assert_eq!(result.sources.civitai, "no-token");
        assert!(mock.calls.lock().unwrap().last().unwrap().0.query().unwrap().contains("period=Month"));
        mock.fail_civ.store(true, Ordering::Relaxed);
        assert_eq!(query(Some(&client), dir.path(), &TASKS[0], "30d", 12).await.status.state, "unavailable");
        mock.fail_hf.store(false, Ordering::Relaxed);
        let before = mock.calls.lock().unwrap().len();
        assert_eq!(query(Some(&client), dir.path(), &TASKS[1], "30d", 12).await.sources.civitai, "off");
        assert_eq!(mock.calls.lock().unwrap().len() - before, 1);
        server.abort();
    }

    #[tokio::test]
    async fn snapshots_skip_existing_day_and_90d_routes_show_partial_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, server) = mock_server().await;
        let client = client(dir.path(), &origin);
        let today = now() / DAY;
        take_snapshot(&client, dir.path(), today).await.unwrap();
        let count = mock.calls.lock().unwrap().len();
        take_snapshot(&client, dir.path(), today).await.unwrap();
        assert_eq!(mock.calls.lock().unwrap().len(), count);
        let rows = SnapshotStore::new(dir.path()).read(today).await.unwrap();
        assert_eq!(rows[0].1.tasks.len(), 10);
        assert_eq!(rows[0].1.tasks["make-picture"][0].downloads, Some(2571722));
        let result = query(Some(&client), dir.path(), &TASKS[0], "90d", 12).await;
        assert_eq!(result.status.state, "collecting");
        assert!(result.items.is_empty());
        let store = SnapshotStore::new(dir.path());
        store.write(&snapshot(today - 10, Some(10), 1)).await.unwrap();
        store.write(&snapshot(today, Some(100), 5)).await.unwrap();
        let result = query(Some(&client), dir.path(), &TASKS[0], "90d", 12).await;
        assert_eq!(result.status.state, "collecting");
        assert_eq!(result.items[0].change.downloads, Some(90));
        assert_eq!(result.items[0].downloads, None);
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
        for route in ["tasks", "trending?task=make-picture&window=now", "trending?task=make-picture&window=30d", "trending?task=make-picture&window=90d", "picks"] {
            assert_eq!(http.get(format!("{base}/{route}")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
            let response = http.get(format!("{base}/{route}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let value: Value = response.json().await.unwrap();
            if route == "tasks" { assert_eq!(value["tasks"].as_array().unwrap().len(), 10); }
            if route == "picks" { assert_eq!(value, json!({"version": 1, "updated": null, "tasks": {}})); }
        }
        for query in ["", "?task=unknown", "?task=make-picture&window=year", "?task=make-picture&limit=0", "?task=make-picture&limit=51", "?task=make-picture&limit=bad"] {
            let response = http.get(format!("{base}/trending{query}")).bearer_auth(&key).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.json::<Value>().await.unwrap()["error"]["code"], "source_error");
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
