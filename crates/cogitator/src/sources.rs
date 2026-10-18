//! Model variants and stated card data from the Hugging Face and Civitai APIs.

use crate::families::{Catalog, Resolved};
use crate::manager::Manager;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use cogitator_core::config::SourceConfig;
use futures_util::{StreamExt, stream};
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceFile {
    pub name: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuantTier {
    pub name: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Variant {
    pub id: String,
    pub source: String,
    pub url: String,
    pub name: String,
    pub maker: Option<String>,
    pub base: Option<String>,
    pub relation: String,
    pub kind: String,
    pub formats: Vec<String>,
    pub quant_tiers: Vec<QuantTier>,
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub license: Option<String>,
    pub gated: Option<bool>,
    pub nsfw: Option<bool>,
    pub pipeline_tag: Option<String>,
    pub tags: Vec<String>,
    pub files: Vec<SourceFile>,
    pub requires: Vec<String>,
    pub family: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceImage {
    pub url: String,
    #[serde(rename = "nsfwLevel")]
    pub nsfw_level: Option<u64>,
    #[serde(rename = "type")]
    pub media_type: Option<String>,
    pub meta: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ModelCard {
    pub variant: Variant,
    pub text: Option<String>,
    pub card_status: String,
    pub card_data: Value,
    pub revision: Option<String>,
    pub trained_words: Vec<String>,
    pub images: Vec<SourceImage>,
    pub fetched_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceStatus {
    pub huggingface: String,
    pub civitai: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct VariantsResponse {
    pub base: String,
    pub variants: Vec<Variant>,
    pub fetched_at: u64,
    pub sources: SourceStatus,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("That source id or search query can't be used. Check its spelling and format.")]
    Invalid,
    #[error("One of the source limit settings is invalid. Check the source_ keys under [media].")]
    Config,
    #[error("The request to Hugging Face or Civitai failed.")]
    Request,
    #[error("Hugging Face or Civitai answered with HTTP {0}.")]
    Http(u16),
    #[error("The source's reply was malformed or bigger than source_max_response_bytes allows.")]
    Data,
    #[error("The source cache couldn't be written to disk.")]
    Cache,
}

#[derive(Serialize, Deserialize)]
struct CachedResponse {
    fetched_at: u64,
    etag: Option<String>,
    last_modified: Option<String>,
    body: String,
    #[serde(default)]
    next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    builds: Option<BTreeMap<String, Vec<crate::media_sizes::Build>>>,
}

pub struct SourceClient {
    pub(crate) config: SourceConfig,
    pub(crate) search_pools: tokio::sync::Mutex<crate::trending::CatalogCache>,
    cache_dir: PathBuf,
    http: reqwest::Client,
    permits: Semaphore,
    size_permits: Semaphore,
    hf: String,
    civitai: String,
    token: Option<String>,
    backoff_until: [AtomicU64; 2],
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn epoch_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn repo_id(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    [owner, name].iter().all(|s| !s.is_empty() && *s != "." && *s != ".." && s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
}

fn family(name: &str, base: Option<&str>) -> Option<String> {
    match Catalog::builtin().resolve(name, base) {
        Resolved::Family(f) => Some(f.id.clone()),
        Resolved::Group(id, _) => Some(id.to_string()),
        Resolved::Unknown => None,
    }
}

fn evidence(name: &str, tags: &[String], files: &[SourceFile]) -> String {
    std::iter::once(name).chain(tags.iter().map(String::as_str)).chain(files.iter().map(|f| f.name.as_str())).collect::<Vec<_>>().join(" ").to_ascii_lowercase().replace('_', "-")
}

fn has_token(evidence: &str, token: &str) -> bool {
    evidence.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == token)
}

fn formats_and_requires(evidence: &str) -> (Vec<String>, Vec<String>) {
    let mut formats = BTreeSet::new();
    for format in ["gguf", "fp8", "int8", "nvfp4", "mxfp4", "bf16", "fp16", "fp32", "int4", "mlx", "safetensors", "onnx", "tflite", "sdnq", "nunchaku"] {
        if evidence.contains(format) {
            formats.insert(format.to_string());
        }
    }
    if evidence.contains("mflux") {
        formats.insert("mlx".into());
    }
    for precision in ["2bit", "3bit", "4bit", "6bit", "8bit"] {
        if evidence.contains(precision) {
            formats.insert(precision.into());
        }
    }
    let mut requires = Vec::new();
    if formats.contains("mlx") || evidence.contains("apple-silicon") || evidence.contains("coreml") {
        requires.push("apple-silicon".into());
    }
    if evidence.contains("android") {
        requires.push("android".into());
    }
    if has_token(evidence, "unity") || has_token(evidence, "sentis") {
        requires.push("unity".into());
    }
    (formats.into_iter().collect(), requires)
}

fn kind(evidence: &str) -> &'static str {
    let encoder = evidence.contains("text-encoder") || evidence.contains("text-encorder");
    let vae = has_token(evidence, "vae");
    if encoder && vae {
        "other"
    } else if encoder {
        "text-encoder"
    } else if vae {
        "vae"
    } else if ["lora", "loras", "lycoris", "locon"].iter().any(|token| has_token(evidence, token)) {
        "lora"
    } else if evidence.contains("embedding") || evidence.contains("controlnet") || evidence.contains("adapter") && !evidence.contains("base-model:adapter:") {
        "other"
    } else {
        "checkpoint"
    }
}

fn classify_kind(name: &str, tags: &[String], files: &[SourceFile]) -> &'static str {
    let primary = kind(&evidence(name, tags, &[]));
    if primary != "checkpoint" { return primary }
    let weights: Vec<_> = files.iter().filter(|f| [".safetensors", ".gguf", ".ckpt", ".bin", ".pt", ".pth"].iter().any(|ext| f.name.to_ascii_lowercase().ends_with(ext))).cloned().collect();
    if weights.is_empty() || weights.iter().any(|f| kind(&evidence(&f.name, &[], &[])) == "checkpoint") { return "checkpoint" }
    kind(&evidence("", &[], &weights))
}

fn quant_tiers(files: &[SourceFile]) -> Vec<QuantTier> {
    let mut tiers: BTreeMap<String, Vec<&SourceFile>> = BTreeMap::new();
    for file in files {
        if file.name.to_ascii_lowercase().ends_with(".gguf") {
            let quant = crate::resolver::parse_quant(&file.name.to_ascii_lowercase());
            if quant != "full" {
                tiers.entry(quant).or_default().push(file);
            }
        }
    }
    tiers.into_iter().map(|(name, files)| QuantTier { name, size_bytes: files.iter().try_fold(0u64, |size, f| size.checked_add(f.size_bytes?)) }).collect()
}

/// Relation filters are hints; conversion formats and component packs often carry finetune tags.
pub fn normalize_huggingface(record: &Value, base: Option<&str>, hint: &str) -> Result<Variant, SourceError> {
    let repo = record["id"].as_str().filter(|r| repo_id(r)).ok_or(SourceError::Data)?;
    let tags = strings(&record["tags"]);
    let files: Vec<_> = record["siblings"].as_array().into_iter().flatten().filter_map(|f| Some(SourceFile { name: text(f, "rfilename")?, size_bytes: f["size"].as_u64().or_else(|| f["lfs"]["size"].as_u64()) })).collect();
    let library = record["library_name"].as_str().unwrap_or("");
    let facts = evidence(&format!("{repo} {library}"), &tags, &files);
    let (formats, requires) = formats_and_requires(&facts);
    let kind = classify_kind(repo, &tags, &files);
    let quant_tiers = quant_tiers(&files);
    let stated_base = strings(&record["cardData"]["base_model"]).into_iter().next().or_else(|| tags.iter().find_map(|t| t.strip_prefix("base_model:").filter(|s| repo_id(s)).map(str::to_string))).or_else(|| base.filter(|b| *b != repo).map(str::to_string));
    let tagged_relation = ["adapter", "merge", "quantized", "finetune"].into_iter().find(|r| tags.iter().any(|t| t.starts_with(&format!("base_model:{r}:"))));
    let relation = if base == Some(repo) || hint == "official" || hint.is_empty() && stated_base.is_none() {
        "official"
    } else if kind == "lora" {
        "adapter"
    } else if facts.contains("merge") && tagged_relation == Some("merge") {
        "merge"
    } else if !quant_tiers.is_empty() || formats.iter().any(|f| ["gguf", "fp8", "int8", "nvfp4", "mxfp4", "int4", "2bit", "3bit", "4bit", "6bit", "8bit", "sdnq", "nunchaku"].contains(&f.as_str())) || facts.contains("quantized") {
        "quantized"
    } else {
        tagged_relation.unwrap_or(if ["finetune", "adapter", "merge", "quantized"].contains(&hint) { hint } else { "finetune" })
    };
    let license = text(&record["cardData"], "license").or_else(|| text(record, "license")).or_else(|| tags.iter().find_map(|t| t.strip_prefix("license:").map(str::to_string)));
    let gated = match &record["gated"] {
        Value::Bool(b) => Some(*b),
        Value::String(s) => Some(s != "false"),
        _ => None,
    };
    Ok(Variant {
        id: format!("hf:{repo}"), source: "huggingface".into(), url: format!("https://huggingface.co/{repo}"), name: repo.split_once('/').unwrap().1.to_string(),
        maker: text(record, "author").or_else(|| repo.split_once('/').map(|(owner, _)| owner.to_string())),
        family: family(repo, stated_base.as_deref()), base: stated_base, relation: relation.into(), kind: kind.into(), formats, quant_tiers,
        downloads: record["downloads"].as_u64(), likes: record["likes"].as_u64(), created_at: text(record, "createdAt"), updated_at: text(record, "lastModified"),
        license, gated, nsfw: record["cardData"]["nsfw"].as_bool().or_else(|| tags.iter().any(|t| t.eq_ignore_ascii_case("nsfw")).then_some(true)),
        pipeline_tag: text(record, "pipeline_tag"), tags, files, requires,
    })
}

pub fn normalize_civitai(model: &Value) -> Result<Vec<Variant>, SourceError> {
    let model_id = model["id"].as_u64().ok_or(SourceError::Data)?;
    let name = model["name"].as_str().ok_or(SourceError::Data)?;
    let model_type = model["type"].as_str().unwrap_or("Other").to_ascii_lowercase();
    let kind = match model_type.as_str() {
        "checkpoint" => "checkpoint",
        "lora" | "locon" | "lycoris" => "lora",
        "vae" => "vae",
        "textencoder" | "text-encoder" => "text-encoder",
        _ => "other",
    };
    let versions = model["modelVersions"].as_array().ok_or(SourceError::Data)?;
    versions.iter().map(|v| {
        let version_id = v["id"].as_u64().ok_or(SourceError::Data)?;
        let tags = strings(&model["tags"]);
        let files: Vec<_> = v["files"].as_array().into_iter().flatten().filter_map(|f| Some(SourceFile {
            name: text(f, "name")?,
            size_bytes: f["sizeKB"].as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n < u64::MAX as f64 / 1024.0).map(|n| (n * 1024.0).round() as u64),
        })).collect();
        let version_name = text(v, "name").unwrap_or_default();
        let facts = evidence(&format!("{name} {version_name}"), &tags, &files);
        let (mut formats, requires) = formats_and_requires(&facts);
        for f in v["files"].as_array().into_iter().flatten() {
            for key in ["format", "fp"] {
                if let Some(format) = f["metadata"][key].as_str() {
                    formats.push(format.to_ascii_lowercase());
                }
            }
        }
        formats.sort();
        formats.dedup();
        let relation = if kind == "lora" { "adapter" } else if v["baseModelType"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("merged")) { "merge" } else if formats.iter().any(|f| ["gguf", "fp8", "int8", "nvfp4", "int4"].contains(&f.as_str())) { "quantized" } else { "finetune" };
        let base = text(v, "baseModel");
        Ok(Variant {
            id: format!("civitai:{model_id}:{version_id}"), source: "civitai".into(), url: format!("https://civitai.com/models/{model_id}?modelVersionId={version_id}"),
            name: if version_name.is_empty() { name.to_string() } else { format!("{name} - {version_name}") }, maker: text(&model["creator"], "username"),
            family: family(name, base.as_deref()), base, relation: relation.into(), kind: kind.into(), quant_tiers: quant_tiers(&files), formats,
            downloads: v["stats"]["downloadCount"].as_u64(), likes: v["stats"]["thumbsUpCount"].as_u64(),
            created_at: text(v, "createdAt").or_else(|| text(v, "publishedAt")), updated_at: text(v, "updatedAt"),
            license: text(model, "license"), gated: None, nsfw: model["nsfw"].as_bool(),
            pipeline_tag: None, tags, files, requires,
        })
    }).collect()
}

pub fn merge_variants(variants: impl IntoIterator<Item = Variant>) -> Vec<Variant> {
    let mut by_id: BTreeMap<String, Variant> = BTreeMap::new();
    for variant in variants {
        match by_id.entry(variant.id.clone()) {
            std::collections::btree_map::Entry::Vacant(e) => { e.insert(variant); }
            std::collections::btree_map::Entry::Occupied(mut e) => {
                if variant.files.len() > e.get().files.len() {
                    e.insert(variant);
                }
            }
        }
    }
    let mut variants: Vec<_> = by_id.into_values().collect();
    variants.sort_by(|a, b| b.downloads.cmp(&a.downloads).then_with(|| a.id.cmp(&b.id)));
    variants
}

fn token_from_file(path: &Path, key: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()?.lines().filter_map(|line| {
        let line = line.trim();
        if line.starts_with('#') { return None }
        let (k, v) = line.strip_prefix("export ").unwrap_or(line).split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['\'', '"']).to_string()).filter(|s| !s.is_empty())
    }).next_back()
}

impl SourceClient {
    pub fn new(cache_dir: PathBuf, config: SourceConfig) -> Result<Self, SourceError> {
        if config.source_concurrency == 0 || config.source_concurrency > Semaphore::MAX_PERMITS || config.source_relation_limit == 0 || config.source_search_limit == 0 || config.source_timeout_secs == 0 || config.source_max_response_bytes == 0 || config.source_backoff_ms == 0 || config.source_backoff_ceiling_ms < config.source_backoff_ms {
            return Err(SourceError::Config);
        }
        let token = std::env::var(&config.civitai_token_env).ok().filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("CIVITAI_TOKEN").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| config.civitai_env_file.as_ref().and_then(|p| token_from_file(p, &config.civitai_token_env).or_else(|| token_from_file(p, "CIVITAI_TOKEN"))));
        let http = reqwest::Client::builder().user_agent("cogitator").timeout(Duration::from_secs(config.source_timeout_secs)).build().map_err(|_| SourceError::Request)?;
        Ok(Self { permits: Semaphore::new(config.source_concurrency), size_permits: Semaphore::new(4), config, cache_dir, http, hf: "https://huggingface.co".into(), civitai: "https://civitai.com".into(), token, backoff_until: Default::default(), search_pools: Default::default() })
    }

    /// The most card text handed to the profile reader.
    pub fn card_chars(&self) -> usize {
        self.config.profile_card_chars
    }

    pub fn for_manager(manager: &Manager) -> Result<Self, SourceError> {
        let config = manager.media_config().map(|m| m.sources.clone()).unwrap_or_default();
        let mut client = Self::new(manager.data_dir().join("media").join("sources"), config)?;
        if client.token.is_none() && let Some(engine) = manager.engine_config(cogitator_core::config::MEDIA_ENGINE_ID) {
            client.token = engine.env.get(&client.config.civitai_token_env).cloned().or_else(|| engine.env.get("CIVITAI_TOKEN").cloned()).or_else(|| engine.env_files.iter().rev().find_map(|p| token_from_file(p, &client.config.civitai_token_env).or_else(|| token_from_file(p, "CIVITAI_TOKEN"))));
        }
        Ok(client)
    }

    /// Tests and private mirrors can supply API origins without changing the public source URLs.
    pub fn with_endpoints(mut self, huggingface: &str, civitai: &str) -> Self {
        if self.hf != huggingface.trim_end_matches('/') { self.backoff_until[0].store(0, Ordering::Relaxed); }
        if self.civitai != civitai.trim_end_matches('/') { self.backoff_until[1].store(0, Ordering::Relaxed); }
        self.hf = huggingface.trim_end_matches('/').to_string();
        self.civitai = civitai.trim_end_matches('/').to_string();
        self
    }

    fn cache_path(&self, url: &str, authenticated: bool) -> PathBuf {
        let key = format!("{url}|{authenticated}");
        self.cache_dir.join(format!("{}.json", hex::encode(Sha256::digest(key.as_bytes()))))
    }

    async fn store(&self, path: &Path, cached: &CachedResponse) -> Result<(), SourceError> {
        tokio::fs::create_dir_all(&self.cache_dir).await.map_err(|_| SourceError::Cache)?;
        let bytes = serde_json::to_vec(cached).map_err(|_| SourceError::Data)?;
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|_| SourceError::Cache)?;
        let temp = path.with_extension(format!("{}.tmp", hex::encode(random)));
        tokio::fs::write(&temp, bytes).await.map_err(|_| SourceError::Cache)?;
        let result = tokio::fs::rename(&temp, path).await.map_err(|_| SourceError::Cache);
        if result.is_err() { let _ = tokio::fs::remove_file(&temp).await; }
        result
    }

    async fn get(&self, url: reqwest::Url, civitai: bool) -> Result<CachedResponse, SourceError> {
        let ttl = self.config.source_cache_ttl_secs.min(self.config.source_cache_ttl_ceiling_secs);
        self.get_with_ttl(url, civitai, ttl).await
    }

    pub(crate) fn backing_off(&self, civitai: bool) -> bool {
        self.backoff_until[usize::from(civitai)].load(Ordering::Relaxed) > epoch_millis()
    }

    pub(crate) fn civitai_status(&self) -> &str {
        if self.token.is_some() { "ok" } else { "no-token" }
    }

    #[cfg(test)]
    pub(crate) fn clear_test_token(&mut self) {
        self.token = None;
    }

    async fn get_with_ttl(&self, url: reqwest::Url, civitai: bool, ttl: u64) -> Result<CachedResponse, SourceError> {
        let _permit = self.permits.acquire().await.map_err(|_| SourceError::Request)?;
        let authenticated = civitai && self.token.is_some();
        let path = self.cache_path(url.as_str(), authenticated);
        let cached = match tokio::fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice::<CachedResponse>(&bytes).ok().filter(|c| c.body.len() <= self.config.source_max_response_bytes),
            Err(_) => None,
        };
        if let Some(c) = cached.as_ref() && c.fetched_at <= now() && now() - c.fetched_at < ttl {
            return Ok(cached.unwrap());
        }
        for attempt in 0..=self.config.source_retries {
            let until = self.backoff_until[usize::from(civitai)].load(Ordering::Relaxed);
            let wait = until.saturating_sub(epoch_millis());
            if wait > 0 {
                if attempt == 0 || wait > self.config.source_backoff_ceiling_ms { return Err(SourceError::Request) }
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
            let mut request = self.http.get(url.clone());
            if civitai && let Some(token) = &self.token {
                request = request.bearer_auth(token);
            }
            if let Some(c) = &cached {
                if let Some(etag) = &c.etag { request = request.header(IF_NONE_MATCH, etag); }
                if let Some(modified) = &c.last_modified { request = request.header(IF_MODIFIED_SINCE, modified); }
            }
            let response = request.send().await.map_err(|_| SourceError::Request)?;
            if response.status() == StatusCode::NOT_MODIFIED {
                let mut cached = cached.ok_or(SourceError::Data)?;
                cached.fetched_at = now();
                self.store(&path, &cached).await?;
                return Ok(cached);
            }
            if matches!(response.status().as_u16(), 429 | 503) {
                let retry_after = response.headers().get(RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).map(|s| s.saturating_mul(1000));
                let backoff = self.config.source_backoff_ms.saturating_mul(2u64.saturating_pow(attempt)).min(self.config.source_backoff_ceiling_ms);
                let wait = retry_after.unwrap_or(backoff);
                self.backoff_until[usize::from(civitai)].fetch_max(epoch_millis().saturating_add(wait), Ordering::Relaxed);
                if wait > self.config.source_backoff_ceiling_ms || attempt == self.config.source_retries { return Err(SourceError::Http(response.status().as_u16())) }
                tokio::time::sleep(Duration::from_millis(wait)).await;
                continue;
            }
            if !response.status().is_success() { return Err(SourceError::Http(response.status().as_u16())) }
            if response.content_length().is_some_and(|n| n > self.config.source_max_response_bytes as u64) { return Err(SourceError::Data) }
            let etag = response.headers().get(ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
            let next_cursor = response.headers().get("link").and_then(|v| v.to_str().ok()).and_then(|link| link.split(',').find_map(|part| {
                let (url, rel) = part.trim().split_once('>')?;
                if !rel.split(';').any(|value| value.trim() == "rel=\"next\"") { return None }
                reqwest::Url::parse(url.strip_prefix('<')?).ok()?.query_pairs().find(|(key, _)| key == "cursor").map(|(_, value)| value.into_owned())
            }));
            let last_modified = response.headers().get(LAST_MODIFIED).and_then(|v| v.to_str().ok()).map(str::to_string);
            let mut bytes = Vec::new();
            let mut chunks = response.bytes_stream();
            while let Some(chunk) = chunks.next().await {
                let chunk = chunk.map_err(|_| SourceError::Request)?;
                if chunk.len() > self.config.source_max_response_bytes.saturating_sub(bytes.len()) { return Err(SourceError::Data) }
                bytes.extend_from_slice(&chunk);
            }
            let cached = CachedResponse { fetched_at: now(), etag, last_modified, body: String::from_utf8(bytes).map_err(|_| SourceError::Data)?, builds: None, next_cursor };
            self.store(&path, &cached).await?;
            return Ok(cached);
        }
        Err(SourceError::Request)
    }

    fn url(&self, path: &str, civitai: bool, query: &[(&str, String)]) -> Result<reqwest::Url, SourceError> {
        let origin = if civitai { &self.civitai } else { &self.hf };
        let mut url = reqwest::Url::parse(&format!("{origin}{path}")).map_err(|_| SourceError::Invalid)?;
        if !query.is_empty() { url.query_pairs_mut().extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str()))); }
        Ok(url)
    }

    async fn json(&self, path: &str, civitai: bool, query: &[(&str, String)]) -> Result<(Value, u64), SourceError> {
        let cached = self.get(self.url(path, civitai, query)?, civitai).await?;
        Ok((serde_json::from_str(&cached.body).map_err(|_| SourceError::Data)?, cached.fetched_at))
    }

    pub async fn huggingface_model(&self, repo: &str) -> Result<Value, SourceError> {
        if !repo_id(repo) { return Err(SourceError::Invalid) }
        self.json(&format!("/api/models/{repo}"), false, &[("blobs", "true".into())]).await.map(|(v, _)| v)
    }

    pub(crate) async fn weight_builds(&self, id: &str) -> Result<Vec<crate::media_sizes::Build>, SourceError> {
        let _permit = self.size_permits.acquire().await.map_err(|_| SourceError::Request)?;
        let civitai = id.starts_with("civitai:");
        let (record, url) = if let Some(repo) = id.strip_prefix("hf:") {
            (self.huggingface_model(repo).await?, self.url(&format!("/api/models/{repo}"), false, &[("blobs", "true".into())])?)
        } else {
            let number = id.strip_prefix("civitai:").and_then(|s| s.parse::<u64>().ok()).filter(|n| *n > 0).ok_or(SourceError::Invalid)?;
            (self.civitai_model(number).await?, self.url(&format!("/api/v1/models/{number}"), true, &[])?)
        };
        let path = self.cache_path(url.as_str(), civitai && self.token.is_some());
        let mut cached = tokio::fs::read(&path).await.ok().and_then(|bytes| serde_json::from_slice::<CachedResponse>(&bytes).ok());
        if let Some(cached) = &cached && serde_json::from_str::<Value>(&cached.body).ok().as_ref() == Some(&record) && let Some(builds) = cached.builds.as_ref().and_then(|b| b.get(id)) {
            return Ok(builds.clone());
        }
        let builds = if civitai { crate::media_sizes::civitai(&record) } else { crate::media_sizes::huggingface(&record) };
        if let Some(cached) = &mut cached && serde_json::from_str::<Value>(&cached.body).ok().as_ref() == Some(&record) {
            cached.builds = Some(BTreeMap::from([(id.to_string(), builds.clone())]));
            self.store(&path, cached).await?;
        }
        Ok(builds)
    }

    pub(crate) async fn trending_query(&self, tag: &str, civitai: bool, order: &str, limit: usize) -> Result<Vec<(Value, Vec<crate::media_sizes::Build>)>, SourceError> {
        if self.backing_off(civitai) { return Err(SourceError::Request) }
        let limit = limit.clamp(1, 100);
        let mut query = if civitai {
            vec![("types", tag.into()), ("sort", if order == "new" { "Newest" } else { "Most Downloaded" }.into()), ("period", if order == "now" { "Week" } else { "Month" }.into())]
        } else {
            vec![("pipeline_tag", tag.into()), ("sort", match order { "now" => "trendingScore", "new" => "createdAt", _ => "downloads" }.into()), ("direction", "-1".into())]
        };
        query.push(("limit", limit.to_string()));
        if !civitai {
            for field in ["downloadsAllTime", "likes", "createdAt", "tags", "cardData"] {
                query.push(("expand[]", field.into()));
            }
        }
        let url = self.url(if civitai { "/api/v1/models" } else { "/api/models" }, civitai, &query)?;
        let mut cached = self.get_with_ttl(url.clone(), civitai, self.config.trending_cache_ttl_secs.min(86400)).await?;
        let value: Value = serde_json::from_str(&cached.body).map_err(|_| SourceError::Data)?;
        let rows = (if civitai { &value["items"] } else { &value }).as_array().ok_or(SourceError::Data)?;
        if civitai && cached.builds.is_none() {
            cached.builds = Some(rows.iter().filter_map(|row| Some((format!("civitai:{}", row["id"].as_u64()?), crate::media_sizes::civitai(row)))).collect());
            let _ = self.store(&self.cache_path(url.as_str(), self.token.is_some()), &cached).await;
        }
        Ok(rows.iter().take(limit).map(|row| {
            let builds = cached.builds.as_ref().and_then(|b| b.get(&format!("civitai:{}", row["id"]))).cloned().unwrap_or_default();
            (row.clone(), builds)
        }).collect())
    }

    pub(crate) async fn search_page(&self, tag: &str, civitai: bool, query_text: &str, order: &str, cursor: Option<&str>) -> Result<(Vec<Value>, Option<String>), SourceError> {
        if self.backing_off(civitai) { return Err(SourceError::Request) }
        let sort = if civitai { match order { "likes" => "Most Liked", "trending" => "Highest Rated", _ => "Most Downloaded" } } else { match order { "likes" => "likes", "trending" => "trendingScore", _ => "downloads" } };
        let mut query = if civitai {
            let mut query = vec![("types", tag.into()), ("sort", sort.into())];
            if !query_text.is_empty() { query.push(("query", query_text.into())); }
            query
        } else {
            vec![("search", query_text.into()), ("pipeline_tag", tag.into()), ("sort", sort.into()), ("direction", "-1".into())]
        };
        query.push(("limit", "100".into()));
        if let Some(cursor) = cursor { query.push(("cursor", cursor.into())); }
        if !civitai {
            for field in ["lastModified", "downloadsAllTime", "likes", "createdAt", "tags", "cardData"] {
                query.push(("expand[]", field.into()));
            }
        }
        let url = self.url(if civitai { "/api/v1/models" } else { "/api/models" }, civitai, &query)?;
        let cached = self.get_with_ttl(url, civitai, self.config.search_cache_ttl_secs.min(900)).await?;
        let value: Value = serde_json::from_str(&cached.body).map_err(|_| SourceError::Data)?;
        let rows = (if civitai { &value["items"] } else { &value }).as_array().ok_or(SourceError::Data)?;
        let next = if civitai { value["metadata"]["nextCursor"].as_str().map(str::to_string).or_else(|| value["metadata"]["nextCursor"].as_u64().map(|n| n.to_string())) } else { cached.next_cursor };
        Ok((rows.iter().take(100).cloned().collect(), next))
    }

    pub async fn huggingface_relations(&self, repo: &str, relation: &str) -> Result<Vec<Value>, SourceError> {
        if !repo_id(repo) || !["quantized", "finetune", "adapter", "merge"].contains(&relation) { return Err(SourceError::Invalid) }
        let (v, _) = self.json("/api/models", false, &[("filter", format!("base_model:{relation}:{repo}")), ("sort", "downloads".into()), ("direction", "-1".into()), ("limit", self.config.source_relation_limit.to_string()), ("full", "true".into())]).await?;
        v.as_array().map(|a| a.iter().take(self.config.source_relation_limit).cloned().collect()).ok_or(SourceError::Data)
    }

    pub async fn civitai_model(&self, id: u64) -> Result<Value, SourceError> {
        self.json(&format!("/api/v1/models/{id}"), true, &[]).await.map(|(v, _)| v)
    }

    pub async fn civitai_search(&self, query: &str) -> Result<Vec<Value>, SourceError> {
        validate_query(query)?;
        let (v, _) = self.json("/api/v1/models", true, &[("query", query.into()), ("sort", "Most Downloaded".into()), ("limit", self.config.source_search_limit.to_string())]).await?;
        v["items"].as_array().map(|a| a.iter().take(self.config.source_search_limit).cloned().collect()).ok_or(SourceError::Data)
    }

    async fn hf_variants(&self, base: &str) -> (Vec<Variant>, bool) {
        let repo = base.strip_prefix("hf:").unwrap_or(base);
        let repo = if repo_id(repo) { repo.to_string() } else {
            let result = self.json("/api/models", false, &[("search", repo.into()), ("sort", "downloads".into()), ("limit", self.config.source_search_limit.to_string())]).await;
            match result.ok().and_then(|(v, _)| v.as_array()?.first()?.get("id")?.as_str().map(str::to_string)) {
                Some(repo) if repo_id(&repo) => repo,
                _ => return (Vec::new(), false),
            }
        };
        let mut ok = true;
        let mut variants = Vec::new();
        match self.huggingface_model(&repo).await.and_then(|v| normalize_huggingface(&v, Some(&repo), "official")) {
            Ok(v) => variants.push(v),
            Err(_) => ok = false,
        }
        let lists = stream::iter(["quantized", "finetune", "adapter", "merge"].map(str::to_string)).map(|relation| {
            let repo = &repo;
            async move {
                let result = self.huggingface_relations(repo, &relation).await;
                (relation, result)
            }
        }).buffer_unordered(self.config.source_concurrency).collect::<Vec<_>>().await;
        let mut records = BTreeMap::new();
        for (relation, result) in lists {
            match result {
                Ok(list) => for record in list {
                    if let Some(id) = record["id"].as_str().filter(|id| repo_id(id)) {
                        records.entry(id.to_string()).or_insert((record, relation.clone()));
                    } else { ok = false; }
                },
                Err(_) => ok = false,
            }
        }
        let detailed = stream::iter(records.into_values()).map(|(record, relation)| {
            let repo = &repo;
            async move {
                let id = record["id"].as_str().unwrap();
                match self.huggingface_model(id).await {
                    Ok(full) => (normalize_huggingface(&full, Some(repo), &relation), true),
                    Err(_) => (normalize_huggingface(&record, Some(repo), &relation), false),
                }
            }
        }).buffer_unordered(self.config.source_concurrency).collect::<Vec<_>>().await;
        for (variant, complete) in detailed {
            ok &= complete;
            match variant { Ok(v) => variants.push(v), Err(_) => ok = false }
        }
        (variants, ok)
    }

    pub async fn variants(&self, base: &str) -> Result<VariantsResponse, SourceError> {
        validate_query(base)?;
        if let Some(id) = base.strip_prefix("civitai:").or_else(|| base.bytes().all(|b| b.is_ascii_digit()).then_some(base)) {
            let id = id.parse::<u64>().map_err(|_| SourceError::Invalid)?;
            let model = self.civitai_model(id).await?;
            let variants = normalize_civitai(&model)?;
            let lookup = variants.first().and_then(|v| v.base.as_deref()).unwrap_or(base);
            let hf = self.hf_variants(lookup).await;
            return Ok(VariantsResponse {
                base: base.into(), variants: merge_variants(hf.0.into_iter().chain(variants)), fetched_at: now(),
                sources: SourceStatus { huggingface: if hf.1 { "ok" } else { "error" }.into(), civitai: if self.token.is_some() { "ok" } else { "no-token" }.into() },
            });
        }
        let hf = self.hf_variants(base);
        let search = base.strip_prefix("hf:").unwrap_or(base).rsplit('/').next().unwrap_or(base).replace(['-', '_'], " ");
        let (hf, civitai) = tokio::join!(hf, self.civitai_search(&search));
        let mut variants = hf.0;
        let mut civitai_ok = true;
        match civitai {
            Ok(models) => for model in models {
                match normalize_civitai(&model) {
                    Ok(found) => variants.extend(found.into_iter().filter(|v| compatible_base(base, v))),
                    Err(_) => civitai_ok = false,
                }
            },
            Err(_) => civitai_ok = false,
        }
        Ok(VariantsResponse {
            base: base.into(), variants: merge_variants(variants), fetched_at: now(),
            sources: SourceStatus { huggingface: if hf.1 { "ok" } else { "error" }.into(), civitai: if !civitai_ok { "error" } else if self.token.is_none() { "no-token" } else { "ok" }.into() },
        })
    }

    pub async fn merge(&self, base: &str) -> Result<Vec<Variant>, SourceError> {
        Ok(self.variants(base).await?.variants)
    }

    pub async fn model_card(&self, id: &str) -> Result<ModelCard, SourceError> {
        if let Some(repo) = id.strip_prefix("hf:") {
            if !repo_id(repo) { return Err(SourceError::Invalid) }
            let (record, fetched_at) = self.json(&format!("/api/models/{repo}"), false, &[("blobs", "true".into())]).await?;
            let variant = normalize_huggingface(&record, None, "")?;
            let revision = text(&record, "sha");
            let rev = revision.as_deref().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or("main");
            let card = self.get(self.url(&format!("/{repo}/raw/{rev}/README.md"), false, &[])?, false).await;
            let (text, card_status) = match card {
                Ok(card) => (Some(card.body), "ok"),
                Err(SourceError::Http(404)) => (None, "missing"),
                Err(SourceError::Http(401 | 403)) => (None, "gated"),
                Err(_) => (None, "error"),
            };
            return Ok(ModelCard { variant, text, card_status: card_status.into(), card_data: record["cardData"].clone(), revision, trained_words: Vec::new(), images: Vec::new(), fetched_at });
        }
        let rest = id.strip_prefix("civitai:").ok_or(SourceError::Invalid)?;
        let (model_id, version_id) = rest.split_once(':').ok_or(SourceError::Invalid)?;
        let model_id = model_id.parse::<u64>().map_err(|_| SourceError::Invalid)?;
        let version_id = version_id.parse::<u64>().map_err(|_| SourceError::Invalid)?;
        let (record, fetched_at) = self.json(&format!("/api/v1/models/{model_id}"), true, &[]).await?;
        let variant = normalize_civitai(&record)?.into_iter().find(|v| v.id == id).ok_or(SourceError::Http(404))?;
        let version = record["modelVersions"].as_array().and_then(|vs| vs.iter().find(|v| v["id"].as_u64() == Some(version_id))).ok_or(SourceError::Data)?;
        let description = [record["description"].as_str(), version["description"].as_str()].into_iter().flatten().collect::<Vec<_>>().join("\n\n");
        let images = version["images"].as_array().into_iter().flatten().filter_map(|image| Some(SourceImage { url: text(image, "url")?, nsfw_level: image["nsfwLevel"].as_u64(), media_type: text(image, "type"), meta: image["meta"].clone() })).collect();
        let card_status = if description.is_empty() { "missing" } else { "ok" }.into();
        Ok(ModelCard { variant, text: (!description.is_empty()).then_some(description), card_status, card_data: json!({"model": record, "version": version}), revision: Some(version_id.to_string()), trained_words: strings(&version["trainedWords"]), images, fetched_at })
    }
}

fn validate_query(query: &str) -> Result<(), SourceError> {
    if query.trim().is_empty() || query.len() > 200 || query.chars().any(char::is_control) { return Err(SourceError::Invalid) }
    Ok(())
}

fn compatible_base(base: &str, variant: &Variant) -> bool {
    let wanted = base.strip_prefix("hf:").unwrap_or(base);
    let wanted_family = family(wanted, Some(wanted));
    if let (Some(wanted), Some(found)) = (&wanted_family, &variant.family) {
        return wanted == found || wanted.starts_with(&format!("{found}-")) || found.starts_with(&format!("{wanted}-"));
    }
    let normalize = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).flat_map(char::to_lowercase).collect::<String>();
    let wanted = normalize(wanted.rsplit('/').next().unwrap_or(wanted));
    variant.base.as_deref().is_some_and(|base| normalize(base) == wanted)
}

fn error_response(error: SourceError) -> Response {
    let status = match error {
        SourceError::Invalid => StatusCode::BAD_REQUEST,
        SourceError::Http(404) => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_GATEWAY,
    };
    (status, Json(json!({"error": {"message": error.to_string(), "code": "source_error"}}))).into_response()
}

pub(crate) async fn variants_route(State(state): State<crate::gateway::AppState>, Query(query): Query<HashMap<String, String>>) -> Response {
    let Some(base) = query.get("base") else { return error_response(SourceError::Invalid) };
    let Some(client) = state.sources.as_ref() else { return error_response(SourceError::Config) };
    match client.variants(base).await { Ok(result) => Json(result).into_response(), Err(error) => error_response(error) }
}

pub(crate) async fn model_card_route(State(state): State<crate::gateway::AppState>, Query(query): Query<HashMap<String, String>>) -> Response {
    let Some(id) = query.get("id") else { return error_response(SourceError::Invalid) };
    let Some(client) = state.sources.as_ref() else { return error_response(SourceError::Config) };
    match client.model_card(id).await { Ok(result) => Json(result).into_response(), Err(error) => error_response(error) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::OriginalUri;
    use axum::http::HeaderMap;
    use axum::routing::get;
    use axum::Router;
    use std::sync::Mutex;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const KLEIN: &str = include_str!("../tests/fixtures/klein-variants.sample.json");
    const CIVITAI: &str = include_str!("../tests/fixtures/civitai-model.json");
    const BASE: &str = "black-forest-labs/FLUX.2-klein-4B";

    #[test]
    fn the_recorded_klein_lists_keep_repositories_and_correct_noisy_relations() {
        let fixture: Value = serde_json::from_str(KLEIN).unwrap();
        let mut variants = Vec::new();
        for relation in ["quantized", "finetune", "adapter", "merge"] {
            for record in fixture[relation].as_array().unwrap() {
                variants.push(normalize_huggingface(record, Some(BASE), relation).unwrap());
            }
        }
        let variants = merge_variants(variants);
        assert_eq!(variants.len(), 36);
        assert_eq!(variants[0].id, "hf:Comfy-Org/vae-text-encorder-for-flux-klein-4b");
        assert!(variants.windows(2).all(|v| v[0].downloads >= v[1].downloads));
        let find = |id: &str| variants.iter().find(|v| v.id == format!("hf:{id}")).unwrap();
        assert_eq!(find("unsloth/FLUX.2-klein-4B-GGUF").downloads, Some(369398));
        assert_eq!(find("unsloth/FLUX.2-klein-4B-FP8").relation, "quantized");
        assert_eq!(find("Comfy-Org/vae-text-encorder-for-flux-klein-4b").kind, "other");
        assert_eq!(find("ponpoke/flux2-klein-4b-uncensored-text-encoder").kind, "text-encoder");
        assert_eq!(find("ponpoke/flux2-klein-4b-uncensored-text-encoder").relation, "quantized");
        assert_eq!(find("mlx-community/FLUX.2-Klein-4B-4bit").requires, ["apple-silicon"]);
        assert_eq!(find("mlx-community/FLUX.2-Klein-4B-4bit").relation, "quantized");
        assert_eq!(find("dtaddis/localimagegen-flux2-klein-4b-unity").requires, ["unity"]);
        assert_eq!(find("ZawShiShawn/gestura-flux2-klein-4b-litert-tflite").requires, ["android"]);
        assert_eq!(find("Limbicnation/pixel-art-lora").relation, "adapter");
        assert_eq!(variants[0].family.as_deref(), Some("flux2-klein-4b"));
    }

    #[test]
    fn one_repository_reports_quant_tiers_and_summed_shard_sizes() {
        let record = json!({"id": "owner/klein-4b", "gated": "manual", "cardData": {"license": "apache-2.0", "base_model": [BASE]}, "siblings": [
            {"rfilename": "model-Q4_K_M-00001-of-00002.gguf", "size": 100},
            {"rfilename": "model-Q4_K_M-00002-of-00002.gguf", "lfs": {"size": 200}},
            {"rfilename": "model-Q8_0.gguf", "size": 600},
            {"rfilename": "model-IQ3_XXS.gguf"}
        ]});
        let variant = normalize_huggingface(&record, None, "finetune").unwrap();
        assert_eq!(variant.quant_tiers, vec![QuantTier { name: "IQ3_XXS".into(), size_bytes: None }, QuantTier { name: "Q4_K_M".into(), size_bytes: Some(300) }, QuantTier { name: "Q8_0".into(), size_bytes: Some(600) }]);
        assert_eq!(variant.gated, Some(true));
        assert_eq!(variant.license.as_deref(), Some("apache-2.0"));
        assert_eq!(variant.base.as_deref(), Some(BASE));
        let serialized = serde_json::to_value(&variant).unwrap();
        let keys: BTreeSet<_> = serialized.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["id", "source", "url", "name", "maker", "base", "relation", "kind", "formats", "quant_tiers", "downloads", "likes", "created_at", "updated_at", "license", "gated", "nsfw", "pipeline_tag", "tags", "files", "requires", "family"].into_iter().collect());
        assert_eq!(serde_json::from_value::<Variant>(serialized).unwrap(), variant);
    }

    #[test]
    fn checkpoint_parts_and_publisher_names_do_not_change_the_kind() {
        let record = json!({"id": "flora/FLUX.2-klein-4B", "siblings": [
            {"rfilename": "transformer/model.safetensors"},
            {"rfilename": "text_encoder/model.safetensors"},
            {"rfilename": "vae/model.safetensors"}
        ]});
        assert_eq!(normalize_huggingface(&record, None, "").unwrap().kind, "checkpoint");
        let pack = json!({"id": "owner/parts", "siblings": [{"rfilename": "text_encoder/model.safetensors"}, {"rfilename": "vae/model.safetensors"}]});
        assert_eq!(normalize_huggingface(&pack, Some(BASE), "finetune").unwrap().kind, "other");
        let encoder = json!({"id": "owner/parts", "siblings": [{"rfilename": "text_encoder/model.safetensors"}]});
        assert_eq!(normalize_huggingface(&encoder, Some(BASE), "finetune").unwrap().kind, "text-encoder");
    }

    #[test]
    fn civitai_popularity_belongs_to_each_version() {
        let model: Value = serde_json::from_str(CIVITAI).unwrap();
        let variants = normalize_civitai(&model).unwrap();
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].id, "civitai:42:101");
        assert_eq!(variants[0].downloads, Some(1700));
        assert_eq!(variants[0].likes, Some(65));
        assert_eq!(variants[0].files[0].size_bytes, Some(131584));
        assert_eq!(variants[0].relation, "adapter");
        assert_eq!(variants[0].family.as_deref(), Some("flux2-klein-4b"));
        assert_eq!(variants[0].gated, None);
        assert_eq!(variants[0].nsfw, Some(false));
        assert!(compatible_base(BASE, &variants[0]));
        assert!(!compatible_base("SDXL", &variants[0]));
        let mut combined = variants.clone();
        combined.extend(variants);
        let combined = merge_variants(combined);
        assert_eq!(combined.len(), 2);
        assert_eq!(combined[0].id, "civitai:42:101");
    }

    #[derive(Default)]
    struct Mock {
        requests: Mutex<Vec<(String, HeaderMap)>>,
        calls: AtomicUsize,
        active: AtomicUsize,
        peak: AtomicUsize,
    }

    async fn upstream(State(mock): State<Arc<Mock>>, OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Response {
        mock.requests.lock().unwrap().push((uri.to_string(), headers.clone()));
        let call = mock.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(headers.get("user-agent").unwrap(), "cogitator");
        if uri.path().starts_with("/slow/") {
            let active = mock.active.fetch_add(1, Ordering::SeqCst) + 1;
            mock.peak.fetch_max(active, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(10)).await;
            mock.active.fetch_sub(1, Ordering::SeqCst);
        }
        if uri.path() == "/retry" && call == 0 { return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")], "").into_response() }
        if uri.path() == "/fail" || uri.path().starts_with("/failed/") { return StatusCode::SERVICE_UNAVAILABLE.into_response() }
        if headers.contains_key("if-none-match") {
            assert_eq!(headers["if-none-match"], "\"revision-1\"");
            assert_eq!(headers["if-modified-since"], "Wed, 01 Oct 2025 12:00:00 GMT");
            return StatusCode::NOT_MODIFIED.into_response();
        }
        if uri.path() == "/missing/FLUX.2-klein-4B/raw/abc123/README.md" { return StatusCode::NOT_FOUND.into_response() }
        if uri.path().ends_with("/README.md") { return "# Klein\n\nThe source card text.\n".into_response() }
        let query: HashMap<String, String> = reqwest::Url::parse(&format!("http://localhost{uri}")).unwrap().query_pairs().into_owned().collect();
        let body = if uri.path().starts_with("/api/v1/models") {
            if uri.path() == "/api/v1/models" { json!({"items": [serde_json::from_str::<Value>(CIVITAI).unwrap()]}) } else { serde_json::from_str(CIVITAI).unwrap() }
        } else if uri.path() == "/api/models" {
            assert_eq!(query.get("sort").unwrap(), "downloads");
            if let Some(filter) = query.get("filter") {
                let relation = filter.strip_prefix("base_model:").unwrap().split(':').next().unwrap();
                assert_eq!(query["limit"], "2");
                let fixture: Value = serde_json::from_str(KLEIN).unwrap();
                Value::Array(fixture[relation].as_array().unwrap().iter().take(2).cloned().collect())
            } else { json!([{"id": BASE}]) }
        } else if uri.path().starts_with("/api/models/") {
            let repo = uri.path().trim_start_matches("/api/models/");
            assert_eq!(query.get("blobs").unwrap(), "true");
            let fixture: Value = serde_json::from_str(KLEIN).unwrap();
            let mut record = fixture.as_object().unwrap().values().flat_map(|v| v.as_array().unwrap()).find(|r| r["id"].as_str() == Some(repo)).cloned().unwrap_or_else(|| json!({"id": repo, "downloads": 900000, "likes": 1000, "tags": []}));
            record["sha"] = json!("abc123");
            record["gated"] = json!(false);
            record["siblings"] = json!([{"rfilename": "model-Q4_K_M.gguf", "size": 100}]);
            record["cardData"] = json!({"license": "apache-2.0"});
            record
        } else { json!({"value": "cached"}) };
        ([("etag", "\"revision-1\""), ("last-modified", "Wed, 01 Oct 2025 12:00:00 GMT")], Json(body)).into_response()
    }

    async fn mock_server() -> (String, Arc<Mock>, tokio::task::JoinHandle<()>) {
        let mock = Arc::new(Mock::default());
        let router = Router::new().route("/{*path}", get(upstream)).with_state(mock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (origin, mock, task)
    }

    fn config() -> SourceConfig {
        SourceConfig { source_relation_limit: 2, source_search_limit: 2, source_backoff_ms: 1, source_backoff_ceiling_ms: 5, civitai_token_env: "COGITATOR_SOURCE_TEST_UNUSED_TOKEN".into(), ..SourceConfig::default() }
    }

    fn client(dir: &Path, origin: &str, config: SourceConfig) -> SourceClient {
        let mut client = SourceClient::new(dir.to_path_buf(), config).unwrap().with_endpoints(origin, origin);
        client.token = None;
        client
    }

    #[tokio::test]
    async fn cache_survives_restart_and_revalidates_with_both_validators() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, task) = mock_server().await;
        let first = client(dir.path(), &origin, config());
        first.json("/cached", false, &[]).await.unwrap();
        let second = client(dir.path(), &origin, config());
        assert_eq!(second.json("/cached", false, &[]).await.unwrap().0["value"], "cached");
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        let stale = client(dir.path(), &origin, SourceConfig { source_cache_ttl_ceiling_secs: 0, ..config() });
        assert_eq!(stale.json("/cached", false, &[]).await.unwrap().0["value"], "cached");
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn rate_limits_retry_and_response_sizes_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, task) = mock_server().await;
        let normal = client(dir.path(), &origin, config());
        normal.json("/retry", false, &[]).await.unwrap();
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
        assert!(matches!(normal.json("/fail", false, &[]).await, Err(SourceError::Http(503))));
        assert_eq!(mock.calls.load(Ordering::SeqCst), 5);
        let tiny = client(dir.path(), &origin, SourceConfig { source_max_response_bytes: 2, ..config() });
        assert!(matches!(tiny.json("/large", false, &[]).await, Err(SourceError::Data)));
        task.abort();
    }

    #[tokio::test]
    async fn request_concurrency_respects_the_configured_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, task) = mock_server().await;
        let client = client(dir.path(), &origin, config());
        let results = stream::iter(0..6).map(|i| {
            let client = &client;
            async move { client.json(&format!("/slow/{i}"), false, &[]).await }
        }).buffer_unordered(6).collect::<Vec<_>>().await;
        assert!(results.into_iter().all(|r| r.is_ok()));
        assert_eq!(mock.peak.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn merged_sources_and_cards_keep_the_stated_data() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, task) = mock_server().await;
        let client = client(dir.path(), &origin, config());
        let result = client.variants(BASE).await.unwrap();
        assert_eq!(result.sources.huggingface, "ok");
        assert_eq!(result.sources.civitai, "no-token");
        assert_eq!(result.variants.len(), 9);
        assert_eq!(result.variants[0].id, format!("hf:{BASE}"));
        assert!(result.variants.windows(2).all(|v| v[0].downloads >= v[1].downloads));
        let hf = client.model_card(&format!("hf:{BASE}")).await.unwrap();
        assert_eq!(hf.card_status, "ok");
        assert_eq!(hf.variant.relation, "official");
        assert_eq!(hf.text.as_deref(), Some("# Klein\n\nThe source card text.\n"));
        assert_eq!(hf.revision.as_deref(), Some("abc123"));
        assert_eq!(hf.card_data["license"], "apache-2.0");
        let civitai = client.model_card("civitai:42:101").await.unwrap();
        assert_eq!(civitai.trained_words, ["pnt"]);
        assert_eq!(civitai.images.len(), 2);
        assert_eq!(civitai.images[1].media_type.as_deref(), Some("video"));
        assert_eq!(civitai.images[1].nsfw_level, Some(4));
        assert_eq!(civitai.images[0].meta["prompt"], "pnt, a red teapot");
        assert!(civitai.text.unwrap().contains("Use the pnt trigger."));
        assert!(!mock.requests.lock().unwrap().iter().any(|(_, h)| h.contains_key("authorization")));
        let missing = client.model_card("hf:missing/FLUX.2-klein-4B").await.unwrap();
        assert_eq!(missing.card_status, "missing");
        assert!(missing.text.is_none());
        let by_id = client.variants("civitai:42").await.unwrap();
        assert_eq!(by_id.base, "civitai:42");
        assert_eq!(by_id.variants.iter().filter(|v| v.source == "civitai").count(), 2);
        task.abort();
    }

    #[tokio::test]
    async fn credentials_stay_in_civitai_headers_and_out_of_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, task) = mock_server().await;
        let mut client = client(dir.path(), &origin, config());
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).unwrap();
        client.token = Some(hex::encode(random));
        client.huggingface_model(BASE).await.unwrap();
        client.civitai_model(42).await.unwrap();
        let token = client.token.as_ref().unwrap();
        for (path, headers) in mock.requests.lock().unwrap().iter() {
            assert_eq!(headers.contains_key("authorization"), path.starts_with("/api/v1/"));
            assert!(!path.contains(token));
        }
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let body = std::fs::read_to_string(file.unwrap().path()).unwrap();
            assert!(!body.contains(token));
        }
        task.abort();
    }

    #[tokio::test]
    async fn one_failed_source_does_not_discard_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, _, task) = mock_server().await;
        let client = client(dir.path(), &origin, config()).with_endpoints(&format!("{origin}/failed"), &origin);
        let result = client.variants(BASE).await.unwrap();
        assert_eq!(result.sources.huggingface, "error");
        assert_eq!(result.sources.civitai, "no-token");
        assert_eq!(result.variants.len(), 2);
        let client = client.with_endpoints(&origin, &format!("{origin}/failed"));
        let result = client.variants(BASE).await.unwrap();
        assert_eq!(result.sources.huggingface, "ok");
        assert_eq!(result.sources.civitai, "error");
        assert!(!result.variants.is_empty());
        task.abort();
    }

    #[tokio::test]
    async fn invalid_input_does_not_make_a_request() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, mock, task) = mock_server().await;
        let client = client(dir.path(), &origin, config());
        for id in ["hf:../x", "hf:owner/../x", "hf:owner/name?token=x", "civitai:x:2", "civitai:1:2:3", "https://example.com"] {
            assert!(matches!(client.model_card(id).await, Err(SourceError::Invalid)));
        }
        assert!(matches!(client.variants("").await, Err(SourceError::Invalid)));
        assert_eq!(mock.calls.load(Ordering::SeqCst), 0);
        task.abort();
    }

    #[tokio::test]
    async fn both_routes_use_the_existing_infer_auth() {
        use cogitator_core::keys::{KeyStore, Scope};
        let dir = tempfile::tempdir().unwrap();
        let (origin, _, task) = mock_server().await;
        let mut cfg: cogitator_core::config::Config = toml::from_str("data_dir = '.'").unwrap();
        cfg.data_dir = dir.path().to_path_buf();
        let manager = Manager::new(&cfg);
        let key_path = dir.path().join("keys.json");
        let mut keys = KeyStore::open(&key_path).unwrap();
        let key = keys.create("sources", Scope::Infer).unwrap();
        let mut state = crate::gateway::app_state(manager, key_path).unwrap();
        state.sources = Some(Arc::new(client(dir.path(), &origin, config())));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, crate::gateway::router(state)).await.unwrap() });
        let http = reqwest::Client::new();
        for route in [format!("variants?base={BASE}"), format!("model-card?id=hf:{BASE}")] {
            let url = format!("{base}/api/v1/media/{route}");
            assert_eq!(http.get(&url).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
            assert_eq!(http.get(&url).bearer_auth(&key).send().await.unwrap().status(), StatusCode::OK);
        }
        assert_eq!(http.get(format!("{base}/api/v1/media/variants")).bearer_auth(&key).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        server.abort();
        task.abort();
    }

    #[tokio::test]
    #[ignore = "calls the public Hugging Face and Civitai APIs"]
    async fn live_klein_variants() {
        let dir = tempfile::tempdir().unwrap();
        let client = SourceClient::new(dir.path().to_path_buf(), config()).unwrap();
        let result = client.variants(BASE).await.unwrap();
        assert_eq!(result.sources.huggingface, "ok");
        assert!(result.variants.iter().any(|v| v.id == format!("hf:{BASE}")));
        assert!(result.variants.iter().any(|v| v.relation == "quantized"));
    }
}
