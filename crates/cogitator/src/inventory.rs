//! Reads which engine builds are installed on this machine, which of them the configured engines run, and, when asked,
//! what the newest upstream release is. Nothing here changes anything on disk.

use std::path::{Path, PathBuf};

use cogitator_core::config::EngineConfig;
use cogitator_core::manifest::Manifest;

/// Where each pinned engine's releases are published. An engine not listed here has no upstream to compare with.
const UPSTREAM: &[(&str, &str)] = &[
    ("llama-cpp", "ggml-org/llama.cpp"),
    ("sd-cpp", "leejet/stable-diffusion.cpp"),
    ("transcribe-cpp", "handy-computer/transcribe.cpp"),
];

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
    let variant_start = ["-cuda-", "-vulkan", "-metal", "-cpu", "-rocm", "-hip"].iter().filter_map(|m| name.find(m)).min()?;
    let (version, variant) = name.split_at(variant_start);
    (!version.is_empty()).then(|| (version.to_string(), variant[1..].to_string()))
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

/// Lists every installed build under `<data_dir>/engines`, marks the pinned ones, and notes which configured engines use each.
pub fn scan(data_dir: &Path, manifest: &Manifest, configured: &[EngineConfig]) -> Vec<Installed> {
    let mut out = Vec::new();
    let Ok(engines) = std::fs::read_dir(data_dir.join("engines")) else {
        return out;
    };
    for engine in engines.flatten() {
        let id = engine.file_name().to_string_lossy().into_owned();
        let Ok(builds) = std::fs::read_dir(engine.path()) else { continue };
        for build in builds.flatten() {
            let name = build.file_name().to_string_lossy().into_owned();
            let Some((version, variant)) = split_build(&name) else { continue };
            let dir = build.path();
            let key = norm(&dir.to_string_lossy());
            let pinned = manifest.engines.iter().any(|e| e.id == id && e.version == version);
            let mut used_by: Vec<String> = configured.iter().filter(|c| norm(&c.command.to_string_lossy()).starts_with(&key)).map(|c| c.id.clone()).collect();
            used_by.sort();
            out.push(Installed { engine: id.clone(), version, variant, dir, pinned, used_by });
        }
    }
    out.sort_by(|a, b| (&a.engine, &a.version, &a.variant).cmp(&(&b.engine, &b.version, &b.variant)));
    out
}

/// The newest release tag upstream publishes for `engine`, or None when the engine has no known upstream.
pub async fn latest_upstream(client: &reqwest::Client, engine: &str) -> Option<String> {
    let repo = UPSTREAM.iter().find(|(id, _)| *id == engine)?.1;
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body: serde_json::Value = client.get(url).header("Accept", "application/vnd.github+json").send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    body.get("tag_name").and_then(|t| t.as_str()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_build_names() {
        assert_eq!(split_build("b11642-cuda-13.4"), Some(("b11642".into(), "cuda-13.4".into())));
        assert_eq!(split_build("master-995-fd21ecf-vulkan"), Some(("master-995-fd21ecf".into(), "vulkan".into())));
        assert_eq!(split_build("v0.3.1-metal"), Some(("v0.3.1".into(), "metal".into())));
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
}
