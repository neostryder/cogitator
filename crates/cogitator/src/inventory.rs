//! Reads which engine builds are installed on this machine, which of them the configured engines run, and, when asked,
//! what the newest upstream release is. Nothing here changes anything on disk.

use std::path::{Path, PathBuf};

use cogitator_core::config::EngineConfig;
use cogitator_core::manifest::Manifest;

/// Where each pinned engine's releases are published, and a name fragment that marks a release carrying real binaries.
/// llama.cpp keeps its `latest` tag on a stub that holds no archives, so the newest build is found by scanning the list.
/// An engine not listed here has no upstream to compare with.
const UPSTREAM: &[(&str, &str, &str)] = &[
    ("llama-cpp", "ggml-org/llama.cpp", "-bin-win-"),
    ("sd-cpp", "leejet/stable-diffusion.cpp", "-bin-win-"),
    ("transcribe-cpp", "handy-computer/transcribe.cpp", "transcribe-native-"),
];

/// One file attached to an upstream release.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub size: u64,
    /// The `sha256:<hex>` digest GitHub shows for the asset, when it shows one.
    pub digest: Option<String>,
    pub url: String,
}

/// The newest upstream release that carries binaries.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

/// One installed build: an engine's `<version>-<variant>` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub engine: String,
    pub version: String,
    pub variant: String,
    pub dir: PathBuf,
    /// Whether this version is the one the bundled catalog pins.
    pub pinned: bool,
    /// The configured engines whose command runs from this folder.
    pub used_by: Vec<String>,
}

/// Splits a folder name such as `b11642-cuda-13.4` or `master-995-fd21ecf-vulkan` into version and variant.
pub fn split_build(name: &str) -> Option<(String, String)> {
    let variant_start = ["-cuda", "-vulkan", "-metal", "-cpu", "-rocm", "-hip"].iter().filter_map(|m| name.find(m)).min()?;
    let (version, variant) = name.split_at(variant_start);
    (!version.is_empty()).then(|| (version.to_string(), variant[1..].to_string()))
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

/// Whether an engine starts from the build folder `key`: through its command, or through an argument that points into it
/// (the ASR adapter loads the transcribe.cpp library named in its `--lib` argument).
fn runs_from(c: &EngineConfig, key: &str) -> bool {
    norm(&c.command.to_string_lossy()).starts_with(key) || c.args.iter().any(|a| norm(a).starts_with(key))
}

/// Lists every installed build under `<data_dir>/engines`, marks the pinned ones, and notes which configured engines use each.
pub fn scan(data_dir: &Path, manifest: &Manifest, configured: &[EngineConfig]) -> Vec<Installed> {
    let mut out = Vec::new();
    let Ok(engines) = std::fs::read_dir(data_dir.join("engines")) else {
        return out;
    };
    for engine in engines.flatten() {
        let folder = engine.file_name().to_string_lossy().into_owned();
        // An older hand-made install used the long name for the stable-diffusion.cpp folder.
        let id = if folder == "stable-diffusion-cpp" { "sd-cpp".to_string() } else { folder };
        let Ok(builds) = std::fs::read_dir(engine.path()) else { continue };
        for build in builds.flatten() {
            if !build.path().is_dir() {
                continue;
            }
            let name = build.file_name().to_string_lossy().into_owned();
            let Some((version, variant)) = split_build(&name) else { continue };
            let dir = build.path();
            let key = norm(&dir.to_string_lossy());
            let pinned = manifest.engines.iter().any(|e| e.id == id && e.version == version);
            let mut used_by: Vec<String> = configured.iter().filter(|c| runs_from(c, &key)).map(|c| c.id.clone()).collect();
            used_by.sort();
            out.push(Installed { engine: id.clone(), version, variant, dir, pinned, used_by });
        }
    }
    out.sort_by(|a, b| (&a.engine, &a.version, &a.variant).cmp(&(&b.engine, &b.version, &b.variant)));
    out
}

/// Picks the first release (the list is newest first) that is not a draft and has an asset whose name holds `marker`.
pub fn pick_release(releases: &serde_json::Value, marker: &str) -> Option<Release> {
    releases.as_array()?.iter().find_map(|r| {
        if r.get("draft").and_then(|d| d.as_bool()).unwrap_or(false) {
            return None;
        }
        let assets: Vec<ReleaseAsset> = r
            .get("assets")?
            .as_array()?
            .iter()
            .filter_map(|a| {
                Some(ReleaseAsset {
                    name: a.get("name")?.as_str()?.to_string(),
                    size: a.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                    digest: a.get("digest").and_then(|d| d.as_str()).map(str::to_string),
                    url: a.get("browser_download_url")?.as_str()?.to_string(),
                })
            })
            .collect();
        assets.iter().any(|a| a.name.contains(marker)).then(|| Release {
            tag: r.get("tag_name").and_then(|t| t.as_str()).unwrap_or_default().to_string(),
            prerelease: r.get("prerelease").and_then(|p| p.as_bool()).unwrap_or(false),
            assets,
        })
    })
}

/// The newest upstream release for `engine` that carries binaries. The error says why the feed could not be read; an
/// engine with no known upstream is an error too. Pre-releases count: llama.cpp publishes every build as one. A
/// `GITHUB_TOKEN` in the environment lifts GitHub's 60-requests-an-hour limit for anonymous callers.
pub async fn newest_release(client: &reqwest::Client, engine: &str) -> Result<Release, String> {
    let (_, repo, marker) = UPSTREAM.iter().find(|(id, _, _)| *id == engine).ok_or_else(|| "no known upstream".to_string())?;
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=15");
    let mut req = client.get(url).header("Accept", "application/vnd.github+json");
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        if !token.trim().is_empty() {
            req = req.bearer_auth(token.trim());
        }
    }
    let resp = req.send().await.map_err(|e| format!("feed unreachable: {e}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err("rate limited by GitHub (set GITHUB_TOKEN to raise the limit)".to_string());
    }
    if !status.is_success() {
        return Err(format!("feed answered {status}"));
    }
    let body: serde_json::Value = resp.json().await.map_err(|e| format!("feed unreadable: {e}"))?;
    pick_release(&body, marker).ok_or_else(|| "no release with binaries in the newest 15".to_string())
}

/// How long a fetched release record is reused before the feed is asked again.
pub const FEED_TTL_SECS: u64 = 3600;

#[derive(serde::Serialize, serde::Deserialize)]
struct Cached {
    fetched: u64,
    release: Release,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// [`newest_release`] with a one-hour cache under `<data_dir>/updates`, so a check on every engine start costs one
/// request an hour at most. A failed fetch falls back to an older record when one exists, so a rate limit or an
/// offline machine does not hide what was last seen.
pub async fn newest_release_cached(client: &reqwest::Client, data_dir: &Path, engine: &str) -> Result<Release, String> {
    let file = data_dir.join("updates").join(format!("feed-{engine}.json"));
    let stored: Option<Cached> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(c) = &stored {
        if now_secs().saturating_sub(c.fetched) < FEED_TTL_SECS {
            return Ok(c.release.clone());
        }
    }
    match newest_release(client, engine).await {
        Ok(release) => {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(bytes) = serde_json::to_vec(&Cached { fetched: now_secs(), release: release.clone() }) {
                let _ = std::fs::write(&file, bytes);
            }
            Ok(release)
        }
        Err(why) => stored.map(|c| c.release).ok_or(why),
    }
}

/// The tag of the newest release (cached), or the reason it could not be found.
pub async fn latest_upstream(client: &reqwest::Client, data_dir: &Path, engine: &str) -> Result<String, String> {
    newest_release_cached(client, data_dir, engine).await.map(|r| r.tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_build_names() {
        assert_eq!(split_build("b11642-cuda-13.4"), Some(("b11642".into(), "cuda-13.4".into())));
        assert_eq!(split_build("master-995-fd21ecf-vulkan"), Some(("master-995-fd21ecf".into(), "vulkan".into())));
        assert_eq!(split_build("v0.3.1-metal"), Some(("v0.3.1".into(), "metal".into())));
        assert_eq!(split_build("v0.3.1-cuda"), Some(("v0.3.1".into(), "cuda".into())));
        assert_eq!(split_build("junk"), None);
    }

    #[test]
    fn scan_marks_pinned_and_users() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::bundled();
        let pinned = manifest.engines.iter().find(|e| e.id == "llama-cpp").unwrap().version.clone();
        for build in [format!("{pinned}-cuda-13.4"), "b99999-cuda-13.4".to_string()] {
            std::fs::create_dir_all(dir.path().join("engines/llama-cpp").join(build)).unwrap();
        }
        let toml = format!(
            "data_dir = \"{0}\"\n[[engines]]\nid = \"alpha\"\nuses = [\"x\"]\ncommand = \"{0}/engines/llama-cpp/b99999-cuda-13.4/llama-server\"\nport = 1\nmemory_mb = 1\n",
            dir.path().to_string_lossy().replace('\\', "/")
        );
        let cfg: cogitator_core::config::Config = toml::from_str(&toml).unwrap();
        let found = scan(dir.path(), &manifest, &cfg.engines);
        assert_eq!(found.len(), 2);
        let extra = found.iter().find(|i| i.version == "b99999").unwrap();
        assert!(!extra.pinned);
        assert_eq!(extra.used_by, vec!["alpha".to_string()]);
        assert!(found.iter().find(|i| i.version == pinned).unwrap().pinned);
    }

    #[test]
    fn skips_a_release_with_no_binaries() {
        let feed = serde_json::json!([
            {"tag_name": "v0.8.0", "prerelease": false, "assets": [{"name": "nightly-tag.txt", "size": 7, "browser_download_url": "https://x/n"}]},
            {"tag_name": "b12096", "prerelease": true, "assets": [
                {"name": "llama-b12096-bin-win-cuda-13.4-x64.zip", "size": 9, "digest": "sha256:ab", "browser_download_url": "https://x/a"}
            ]},
            {"tag_name": "b12095", "prerelease": true, "assets": []}
        ]);
        let r = pick_release(&feed, "-bin-win-").unwrap();
        assert_eq!(r.tag, "b12096");
        assert!(r.prerelease);
        assert_eq!(r.assets[0].digest.as_deref(), Some("sha256:ab"));
        assert!(pick_release(&feed, "nothing-like-this").is_none());
    }

    #[tokio::test]
    async fn a_fresh_cache_answers_without_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let release = Release { tag: "b1".into(), prerelease: true, assets: vec![] };
        let cached = Cached { fetched: now_secs(), release: release.clone() };
        std::fs::create_dir_all(dir.path().join("updates")).unwrap();
        std::fs::write(dir.path().join("updates/feed-llama-cpp.json"), serde_json::to_vec(&cached).unwrap()).unwrap();
        let client = reqwest::Client::new();
        assert_eq!(newest_release_cached(&client, dir.path(), "llama-cpp").await.unwrap(), release);
        // An engine with no known upstream and no record is an error.
        assert_eq!(latest_upstream(&client, dir.path(), "no-such-engine").await, Err("no known upstream".to_string()));
    }
}
