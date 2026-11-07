//! Installs pinned engine builds and records downloaded model weights in a lock file.

use crate::fetch::{self, FetchError};
use cogitator_core::catalog::{CatalogFile, CatalogModel};
use cogitator_core::manifest::{EngineSpec, Manifest, ManifestError, Unpack, host_platform};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{0}")]
    Other(String),
}

pub type Progress<'a> = &'a (dyn Fn(&str, u64, Option<u64>) + Sync);

#[derive(Debug, Serialize, Deserialize)]
struct InstalledMarker {
    engine: String,
    version: String,
    variant: String,
    files: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct EngineInstall {
    pub dir: PathBuf,
    pub binary: PathBuf,
    pub already: bool,
}

pub fn engine_dir(data_dir: &Path, spec: &EngineSpec, variant: &str) -> PathBuf {
    data_dir.join("engines").join(&spec.id).join(format!("{}-{}", spec.version, variant))
}

/// Downloads every artifact of the chosen build, checks each hash, unpacks, and writes a completion marker.
pub async fn install_engine(
    client: &reqwest::Client,
    manifest: &Manifest,
    data_dir: &Path,
    id: &str,
    variant: Option<&str>,
    progress: Progress<'_>,
) -> Result<EngineInstall, InstallError> {
    record_install(data_dir, id, install_engine_run(client, manifest, data_dir, id, variant, progress)).await
}

async fn install_engine_run(
    client: &reqwest::Client,
    manifest: &Manifest,
    data_dir: &Path,
    id: &str,
    variant: Option<&str>,
    progress: Progress<'_>,
) -> Result<EngineInstall, InstallError> {
    let spec = manifest.engine(id)?;
    let set = spec.select(&host_platform(), variant)?;
    let variant = set[0].variant.clone();
    let dir = engine_dir(data_dir, spec, &variant);
    let binary = dir.join(spec.binary_name());
    let marker = dir.join(".installed.json");
    if marker.exists() && binary.exists() {
        return Ok(EngineInstall { dir, binary, already: true });
    }

    let cache = data_dir.join("cache");
    let mut files = Vec::new();
    for a in &set {
        let archive = cache.join(&a.name);
        let name = a.name.clone();
        let report = move |done: u64, total: Option<u64>| progress(&name, done, total);
        let got = download(data_dir, client, &a.url, &archive, Some(&a.sha256), &report).await?;
        match a.unpack {
            Unpack::Zip => {
                let (src, dst, only) = (archive.clone(), dir.clone(), a.only.clone());
                tokio::task::spawn_blocking(move || if only.is_empty() { fetch::unzip(&src, &dst) } else { fetch::unzip_only(&src, &dst, &only) })
                    .await
                    .map_err(|e| InstallError::Other(e.to_string()))??;
            }
            Unpack::Targz => {
                let (src, dst) = (archive.clone(), dir.clone());
                tokio::task::spawn_blocking(move || fetch::untar_gz(&src, &dst))
                    .await
                    .map_err(|e| InstallError::Other(e.to_string()))??;
            }
            Unpack::None => {
                std::fs::create_dir_all(&dir)?;
                std::fs::copy(&archive, dir.join(&a.name))?;
            }
        }
        files.push((a.name.clone(), got.sha256));
    }
    if !binary.exists() {
        return Err(InstallError::Other(format!("{} is missing after unpacking", binary.display())));
    }
    crate::fetch::make_executable(&binary).map_err(|e| InstallError::Other(e.to_string()))?;
    let record = InstalledMarker { engine: spec.id.clone(), version: spec.version.clone(), variant, files };
    std::fs::write(&marker, serde_json::to_vec_pretty(&record).map_err(|e| InstallError::Other(e.to_string()))?)?;
    // The downloaded archives are kept in the cache so a reinstall needs no network; `cache clear` removes them.
    Ok(EngineInstall { dir, binary, already: false })
}

async fn record_install<T>(data_dir: &Path, model: &str, work: impl std::future::Future<Output = Result<T, InstallError>>) -> Result<T, InstallError> {
    let log = crate::jobs::JobLog::open(data_dir)?;
    let parent = crate::jobs::current().parent_id.and_then(|id| log.get(&id));
    if parent.is_some_and(|job| job.kind == crate::jobs::Kind::Install) {
        return work.await;
    }
    let mut job = log.begin(crate::jobs::Kind::Install, None, Some(model), "install")?;
    job.running()?;
    let result = crate::jobs::CONTEXT.scope(job.context(), work).await;
    job.finish(if result.is_ok() { crate::jobs::State::Done } else { crate::jobs::State::Failed }, if result.is_ok() { "installed" } else { "install_failed" })?;
    result
}

async fn download(client_data: &Path, client: &reqwest::Client, url: &str, dest: &Path, expected: Option<&str>, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<fetch::Fetched, InstallError> {
    let log = crate::jobs::JobLog::open(client_data)?;
    let label = dest.file_name().unwrap_or_default().to_string_lossy();
    let mut job = log.begin(crate::jobs::Kind::Download, None, Some(&label), "download")?;
    job.running()?;
    let report = |done: u64, total: Option<u64>| {
        let line = match total {
            Some(total) => format!("The download received {done} of {total} bytes."),
            None => format!("The download received {done} bytes."),
        };
        log.progress(&job.local_id, &line);
        progress(done, total);
    };
    let result = fetch::download(client, url, dest, expected, &report).await;
    job.finish(if result.is_ok() { crate::jobs::State::Done } else { crate::jobs::State::Failed }, if result.is_ok() { "downloaded" } else { "download_failed" })?;
    result.map_err(InstallError::from)
}

/// How the weights' hash was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trust {
    /// Matches an entry in Cogitator's shipped catalog.
    Pinned,
    /// A hash declared by the publisher (Hugging Face LFS) or by the owner matched the bytes we received.
    Declared,
    /// First download of an unknown file: the hash is recorded as seen, nothing vouched for it.
    FirstDownload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRecord {
    pub name: String,
    pub source: String,
    pub revision: Option<String>,
    pub sha256: String,
    pub size: u64,
    pub trust: Trust,
    pub path: PathBuf,
    /// The catalog entry this file came from, when it did.
    #[serde(default)]
    pub catalog: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ModelLock {
    pub models: Vec<ModelRecord>,
}

impl ModelLock {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("models").join("lock.json")
    }

    pub fn load(data_dir: &Path) -> Result<Self, InstallError> {
        match std::fs::read(Self::path(data_dir)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| InstallError::Other(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), InstallError> {
        let path = Self::path(data_dir);
        std::fs::create_dir_all(path.parent().expect("lock has a parent"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(|e| InstallError::Other(e.to_string()))?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn upsert(&mut self, rec: ModelRecord) {
        // A file name alone is not an identity: several repositories ship a file called mmproj-BF16.gguf.
        self.models.retain(|m| m.name != rec.name || m.path != rec.path);
        self.models.push(rec);
    }
}

fn file_name_of(path: &str) -> Result<String, InstallError> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.is_empty() || name == ".." || name.contains('\\') {
        return Err(InstallError::Other(format!("{path} is not a usable file name")));
    }
    Ok(name.to_string())
}

pub fn hf_endpoint() -> String {
    std::env::var("COGITATOR_HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into())
}

/// Resolves a Hugging Face file to an exact commit and the publisher's SHA-256, without downloading it.
pub struct HfFile {
    pub repo: String,
    pub revision: String,
    pub path: String,
    pub size: u64,
    pub lfs_sha256: Option<String>,
}

pub async fn resolve_hf(
    client: &reqwest::Client,
    endpoint: &str,
    repo: &str,
    file: &str,
    revision: Option<&str>,
) -> Result<HfFile, InstallError> {
    let rev = revision.unwrap_or("main");
    let info: Value = get_json(client, &format!("{endpoint}/api/models/{repo}/revision/{rev}")).await?;
    let sha = info["sha"].as_str().ok_or_else(|| InstallError::Other("no commit sha in the repo info".into()))?.to_string();

    let dir = file.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let tree_url = if dir.is_empty() {
        format!("{endpoint}/api/models/{repo}/tree/{sha}")
    } else {
        format!("{endpoint}/api/models/{repo}/tree/{sha}/{dir}")
    };
    let tree: Value = get_json(client, &tree_url).await?;
    let entry = tree
        .as_array()
        .and_then(|items| items.iter().find(|i| i["path"].as_str() == Some(file)))
        .ok_or_else(|| InstallError::Other(format!("{file} is not in {repo} at {sha}")))?;
    let size = entry["lfs"]["size"].as_u64().or_else(|| entry["size"].as_u64()).unwrap_or(0);
    let lfs_sha256 = entry["lfs"]["oid"].as_str().map(str::to_string);
    Ok(HfFile { repo: repo.to_string(), revision: sha, path: file.to_string(), size, lfs_sha256 })
}

async fn get_json(client: &reqwest::Client, url: &str) -> Result<Value, InstallError> {
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        return Err(FetchError::Status(resp.status().as_u16()).into());
    }
    Ok(resp.json().await?)
}

/// Downloads a Hugging Face file at its exact commit into `models/<repo>/` and records it in the lock file.
pub async fn pull_hf(
    client: &reqwest::Client,
    data_dir: &Path,
    endpoint: &str,
    repo: &str,
    file: &str,
    revision: Option<&str>,
    progress: Progress<'_>,
) -> Result<ModelRecord, InstallError> {
    record_install(data_dir, file, pull_hf_run(client, data_dir, endpoint, repo, file, revision, progress)).await
}

async fn pull_hf_run(
    client: &reqwest::Client,
    data_dir: &Path,
    endpoint: &str,
    repo: &str,
    file: &str,
    revision: Option<&str>,
    progress: Progress<'_>,
) -> Result<ModelRecord, InstallError> {
    let hf = resolve_hf(client, endpoint, repo, file, revision).await?;
    let name = file_name_of(&hf.path)?;
    let dest = data_dir.join("models").join(repo.replace('/', "__")).join(&name);
    let url = format!("{endpoint}/{}/resolve/{}/{}", hf.repo, hf.revision, hf.path);
    let label = name.clone();
    let report = move |done: u64, total: Option<u64>| progress(&label, done, total);
    let got = download(data_dir, client, &url, &dest, hf.lfs_sha256.as_deref(), &report).await?;
    let trust = if hf.lfs_sha256.is_some() { Trust::Declared } else { Trust::FirstDownload };
    let rec = ModelRecord {
        name,
        source: format!("hf:{}", hf.repo),
        revision: Some(hf.revision),
        sha256: got.sha256,
        size: got.size,
        trust,
        path: dest,
        catalog: None,
    };
    let mut lock = ModelLock::load(data_dir)?;
    lock.upsert(rec.clone());
    lock.save(data_dir)?;
    Ok(rec)
}

/// Downloads a model from a direct URL. A given hash is enforced; without one the file is first-download trust.
pub async fn pull_url(
    client: &reqwest::Client,
    data_dir: &Path,
    url: &str,
    name: Option<&str>,
    sha256: Option<&str>,
    progress: Progress<'_>,
) -> Result<ModelRecord, InstallError> {
    record_install(data_dir, name.unwrap_or("model"), pull_url_run(client, data_dir, url, name, sha256, progress)).await
}

async fn pull_url_run(
    client: &reqwest::Client,
    data_dir: &Path,
    url: &str,
    name: Option<&str>,
    sha256: Option<&str>,
    progress: Progress<'_>,
) -> Result<ModelRecord, InstallError> {
    let name = match name {
        Some(n) => file_name_of(n)?,
        None => file_name_of(url.split('?').next().unwrap_or(url))?,
    };
    let dest = data_dir.join("models").join("url").join(&name);
    let label = name.clone();
    let report = move |done: u64, total: Option<u64>| progress(&label, done, total);
    let got = download(data_dir, client, url, &dest, sha256, &report).await?;
    let trust = if sha256.is_some() { Trust::Declared } else { Trust::FirstDownload };
    let rec = ModelRecord { name, source: format!("url:{url}"), revision: None, sha256: got.sha256, size: got.size, trust, path: dest, catalog: None };
    let mut lock = ModelLock::load(data_dir)?;
    lock.upsert(rec.clone());
    lock.save(data_dir)?;
    Ok(rec)
}

fn catalog_record(entry: &CatalogModel, file: &CatalogFile, path: PathBuf) -> ModelRecord {
    ModelRecord {
        name: file.path.rsplit('/').next().unwrap_or(&file.path).to_string(),
        source: entry.source.clone(),
        revision: Some(entry.revision.clone()),
        sha256: file.sha256.clone(),
        size: file.size,
        trust: Trust::Pinned,
        path,
        catalog: Some(entry.id.clone()),
    }
}

/// Downloads every file of a catalog entry at its pinned commit. A file that does not match its pin is refused and deleted.
pub async fn pull_catalog(
    client: &reqwest::Client,
    data_dir: &Path,
    endpoint: &str,
    entry: &CatalogModel,
    progress: Progress<'_>,
) -> Result<Vec<ModelRecord>, InstallError> {
    record_install(data_dir, &entry.id, pull_catalog_run(client, data_dir, endpoint, entry, progress)).await
}

async fn pull_catalog_run(
    client: &reqwest::Client,
    data_dir: &Path,
    endpoint: &str,
    entry: &CatalogModel,
    progress: Progress<'_>,
) -> Result<Vec<ModelRecord>, InstallError> {
    let mut records = Vec::new();
    for file in &entry.files {
        let name = file_name_of(&file.path)?;
        let dest = data_dir.join("models").join(entry.repo().replace('/', "__")).join(&name);
        let url = format!("{endpoint}/{}/resolve/{}/{}", entry.repo(), entry.revision, file.path);
        let label = name.clone();
        let report = move |done: u64, total: Option<u64>| progress(&label, done, total);
        download(data_dir, client, &url, &dest, Some(&file.sha256), &report).await?;
        records.push(catalog_record(entry, file, dest));
    }
    let mut lock = ModelLock::load(data_dir)?;
    for r in &records {
        lock.upsert(r.clone());
    }
    lock.save(data_dir)?;
    Ok(records)
}

/// Records files that are already on disk (an LM Studio folder, say) when they match the catalog pin, without copying them.
pub fn adopt_catalog(data_dir: &Path, entry: &CatalogModel, folder: &Path) -> Result<Vec<ModelRecord>, InstallError> {
    let mut records = Vec::new();
    for file in &entry.files {
        let name = file_name_of(&file.path)?;
        let path = folder.join(&name);
        if !path.is_file() {
            return Err(InstallError::Other(format!("{} is not in {}", name, folder.display())));
        }
        cogitator_core::hashing::verify_file(&path, &file.sha256).map_err(|e| InstallError::Other(format!("{name}: {e}")))?;
        records.push(catalog_record(entry, file, path));
    }
    let mut lock = ModelLock::load(data_dir)?;
    for r in &records {
        lock.upsert(r.clone());
    }
    lock.save(data_dir)?;
    Ok(records)
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    fn rec(name: &str, path: &str, catalog: &str) -> ModelRecord {
        ModelRecord { name: name.into(), source: "hf:x/y".into(), revision: None, sha256: "0".into(), size: 1, trust: Trust::Pinned, path: PathBuf::from(path), catalog: Some(catalog.into()) }
    }

    #[test]
    fn same_file_name_from_two_models_keeps_both_records() {
        let mut lock = ModelLock::default();
        lock.upsert(rec("mmproj-BF16.gguf", "/m/gemma-4-e2b/mmproj-BF16.gguf", "gemma-4-e2b-it-qat"));
        lock.upsert(rec("mmproj-BF16.gguf", "/m/embeddinggemma-2/mmproj-BF16.gguf", "embeddinggemma-2"));
        assert_eq!(lock.models.len(), 2);
        lock.upsert(rec("mmproj-BF16.gguf", "/m/embeddinggemma-2/mmproj-BF16.gguf", "embeddinggemma-2"));
        assert_eq!(lock.models.len(), 2, "a re-pull of the same file replaces its own record only");
    }
}
