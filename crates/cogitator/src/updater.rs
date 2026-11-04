//! Works out what a newer upstream release would mean for a pinned engine: which of the pinned artifacts have a
//! counterpart in the release, with the size and SHA-256 digest the release feed shows for it. Nothing here
//! downloads or installs anything.

use cogitator_core::manifest::{Artifact, EngineSpec};

use crate::inventory::Release;

/// The spellings of a version as they appear inside asset names: the tag itself, the tag without a leading `v`, and
/// for stable-diffusion.cpp's `master-<count>-<hash>` tags the `master-<hash>` form its archives use.
fn version_tokens(version: &str) -> Vec<String> {
    let mut tokens = vec![version.to_string()];
    if let Some(bare) = version.strip_prefix('v') {
        tokens.push(bare.to_string());
    }
    if version.starts_with("master-") {
        if let Some(hash) = version.rsplit('-').next() {
            tokens.push(format!("master-{hash}"));
        }
    }
    tokens.sort_by_key(|t| std::cmp::Reverse(t.len()));
    tokens.dedup();
    tokens
}

/// Replaces the run of digits and dots after `marker` with `#`, so `Ubuntu-24.04` and `Ubuntu-26.04` compare equal.
fn blur_os_version(name: &str, marker: &str) -> String {
    let Some(at) = name.find(marker) else { return name.to_string() };
    let start = at + marker.len();
    let rest = &name[start..];
    let digits = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    format!("{}#{}", &name[..start], &rest[digits..])
}

/// An asset name with its version and the operating-system release it was built on blurred out, so the same build
/// from two releases compares equal.
fn shape(name: &str, version: &str) -> String {
    let mut out = name.to_string();
    for token in version_tokens(version) {
        out = out.replace(&token, "@V");
    }
    for marker in ["Ubuntu-", "macOS-"] {
        out = blur_os_version(&out, marker);
    }
    out
}

/// One pinned artifact and what the release offers for it.
#[derive(Debug, Clone)]
pub enum Match {
    /// The release has one asset of the same shape, and the feed shows its digest.
    Found(Artifact),
    /// The release has the asset but the feed shows no digest, so it cannot be verified.
    NoDigest(String),
    /// A vendor runtime pinned from another host (NVIDIA's CUDA redistributables, for one): it is not part of the
    /// release, so the pinned archive stays as it is. Whether the new build still runs against it is for the smoke
    /// test to say.
    Carried,
    /// Nothing in the release has the same shape.
    Missing,
    /// More than one asset has the same shape; guessing would be wrong.
    Ambiguous(Vec<String>),
}

/// What a release means for one pinned engine.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub engine: String,
    pub from: String,
    pub to: String,
    pub prerelease: bool,
    /// Each pinned artifact with its match, in manifest order.
    pub matches: Vec<(Artifact, Match)>,
}

impl Candidate {
    /// The pinned artifacts for one platform and variant, all of which must be matched for that build to move.
    pub fn build_ready(&self, platform: &str, variant: &str) -> bool {
        let mut any = false;
        for (pinned, m) in &self.matches {
            if pinned.platform == platform && pinned.variant == variant {
                any = true;
                if !matches!(m, Match::Found(_) | Match::Carried) {
                    return false;
                }
            }
        }
        any
    }

    /// The pinned engine with every matched artifact moved to the release. Artifacts without a match are dropped, so
    /// only the builds that `build_ready` accepts are complete.
    pub fn moved(&self, pinned: &EngineSpec) -> EngineSpec {
        EngineSpec {
            id: pinned.id.clone(),
            version: self.to.clone(),
            binary: pinned.binary.clone(),
            artifacts: self
                .matches
                .iter()
                .filter_map(|(old, m)| match m {
                    Match::Found(a) => Some(a.clone()),
                    Match::Carried => Some(old.clone()),
                    _ => None,
                })
                .collect(),
        }
    }
}

/// Matches every artifact `pinned` lists against the assets of `release`.
pub fn candidate(pinned: &EngineSpec, release: &Release) -> Candidate {
    let matches = pinned
        .artifacts
        .iter()
        .map(|art| {
            let want = shape(&art.name, &pinned.version);
            let hits: Vec<_> = release.assets.iter().filter(|a| shape(&a.name, &release.tag) == want).collect();
            let m = match hits.as_slice() {
                [] if !art.url.starts_with("https://github.com/") => Match::Carried,
                [] => Match::Missing,
                [one] => match one.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
                    Some(hex) => Match::Found(Artifact {
                        platform: art.platform.clone(),
                        variant: art.variant.clone(),
                        name: one.name.clone(),
                        url: one.url.clone(),
                        sha256: hex.to_string(),
                        size: one.size,
                        unpack: art.unpack,
                        only: art.only.clone(),
                    }),
                    None => Match::NoDigest(one.name.clone()),
                },
                many => Match::Ambiguous(many.iter().map(|a| a.name.clone()).collect()),
            };
            (art.clone(), m)
        })
        .collect();
    Candidate { engine: pinned.id.clone(), from: pinned.version.clone(), to: release.tag.clone(), prerelease: release.prerelease, matches }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::ReleaseAsset;
    use cogitator_core::manifest::Unpack;

    fn art(platform: &str, variant: &str, name: &str) -> Artifact {
        Artifact {
            platform: platform.into(),
            variant: variant.into(),
            name: name.into(),
            url: format!("https://example.com/{name}"),
            sha256: "0".repeat(64),
            size: 1,
            unpack: Unpack::Zip,
            only: vec![],
        }
    }

    fn asset(name: &str, digest: Option<&str>) -> ReleaseAsset {
        ReleaseAsset { name: name.into(), size: 9, digest: digest.map(str::to_string), url: format!("https://example.com/new/{name}") }
    }

    #[test]
    fn tokens_cover_the_spellings() {
        assert_eq!(version_tokens("v0.3.1"), vec!["v0.3.1", "0.3.1"]);
        assert!(version_tokens("master-995-fd21ecf").contains(&"master-fd21ecf".to_string()));
        assert_eq!(shape("sd-master-fd21ecf-bin-Linux-Ubuntu-24.04-x86_64-vulkan.zip", "master-995-fd21ecf"), "sd-@V-bin-Linux-Ubuntu-#-x86_64-vulkan.zip");
    }

    #[test]
    fn a_new_release_is_matched_by_shape() {
        let pinned = EngineSpec {
            id: "sd-cpp".into(),
            version: "master-995-fd21ecf".into(),
            binary: "sd-server".into(),
            artifacts: vec![
                art("linux-x86_64", "vulkan", "sd-master-fd21ecf-bin-Linux-Ubuntu-24.04-x86_64-vulkan.zip"),
                art("windows-x86_64", "cuda12", "sd-master-fd21ecf-bin-win-cuda12-x64.zip"),
                art("windows-x86_64", "cuda12", "cudart-sd-bin-win-cu12-x64.zip"),
                art("macos-aarch64", "metal", "sd-master-fd21ecf-bin-Darwin-macOS-26.6.2-arm64.zip"),
            ],
        };
        let release = Release {
            tag: "master-1047-984eb06".into(),
            prerelease: false,
            assets: vec![
                asset("sd-master-984eb06-bin-Linux-Ubuntu-26.04-x86_64-vulkan.zip", Some("sha256:aa")),
                asset("sd-master-984eb06-bin-win-cuda12-x64.zip", Some("sha256:bb")),
                asset("cudart-sd-bin-win-cu12-x64.zip", Some("sha256:cc")),
                asset("sd-master-984eb06-bin-Darwin-macOS-26.6.2-arm64.zip", None),
            ],
        };
        let c = candidate(&pinned, &release);
        assert_eq!(c.from, "master-995-fd21ecf");
        assert!(c.build_ready("linux-x86_64", "vulkan"));
        assert!(c.build_ready("windows-x86_64", "cuda12"));
        assert!(!c.build_ready("macos-aarch64", "metal"), "no digest, so it cannot move");
        assert!(!c.build_ready("windows-x86_64", "vulkan"), "not pinned at all");
        let moved = c.moved(&pinned);
        assert_eq!(moved.version, "master-1047-984eb06");
        assert_eq!(moved.artifacts.len(), 3);
        assert_eq!(moved.artifacts[0].sha256, "aa");
    }

    #[test]
    fn a_vendor_runtime_stays_pinned() {
        let mut cuda = art("windows-x86_64", "cuda", "cuda_cudart-windows-x86_64-12.9.79-archive.zip");
        cuda.url = "https://developer.download.nvidia.com/compute/cuda/redist/cuda_cudart/x.zip".into();
        let pinned = EngineSpec {
            id: "t".into(),
            version: "v1.0.0".into(),
            binary: "t.dll".into(),
            artifacts: vec![art("windows-x86_64", "cuda", "t-1.0.0-windows-cuda.tar.gz"), cuda.clone()],
        };
        let mut gh = pinned.artifacts[0].clone();
        gh.url = "https://github.com/o/t/releases/download/v1.0.0/t-1.0.0-windows-cuda.tar.gz".into();
        let pinned = EngineSpec { artifacts: vec![gh, cuda.clone()], ..pinned };
        let release = Release { tag: "v1.1.0".into(), prerelease: false, assets: vec![asset("t-1.1.0-windows-cuda.tar.gz", Some("sha256:aa"))] };
        let c = candidate(&pinned, &release);
        assert!(c.build_ready("windows-x86_64", "cuda"));
        let moved = c.moved(&pinned);
        assert_eq!(moved.artifacts.len(), 2);
        assert_eq!(moved.artifacts[1].name, cuda.name);
    }

    #[test]
    fn two_lookalike_assets_are_not_guessed() {
        let pinned = EngineSpec { id: "x".into(), version: "b1".into(), binary: "x".into(), artifacts: vec![art("linux-x86_64", "cpu", "x-b1-linux.zip")] };
        let release = Release {
            tag: "b2".into(),
            prerelease: true,
            assets: vec![asset("x-b2-linux.zip", Some("sha256:aa")), asset("x-b2-linux.zip", Some("sha256:bb"))],
        };
        let c = candidate(&pinned, &release);
        assert!(matches!(c.matches[0].1, Match::Ambiguous(_)));
        assert!(!c.build_ready("linux-x86_64", "cpu"));
    }
}
