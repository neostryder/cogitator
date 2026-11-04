//! The pinned engine manifest: which engine builds Cogitator may install, and the hash each must have.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Manifest {
    #[serde(default, rename = "engine")]
    pub engines: Vec<EngineSpec>,
}

/// One engine at one pinned version, with a download set per platform and variant.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EngineSpec {
    pub id: String,
    pub version: String,
    /// Path of the server executable inside the unpacked set; `.exe` is added on Windows.
    pub binary: String,
    #[serde(default, rename = "artifact")]
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Artifact {
    /// `windows-x86_64`, `linux-x86_64`, `macos-aarch64` and so on.
    pub platform: String,
    /// Hardware flavor of the build, such as `cuda-13.4`, `metal` or `cpu`.
    pub variant: String,
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub unpack: Unpack,
    /// For a zip: unpack only the files with these names, flat into the engine folder (a runtime that ships
    /// as a large vendor archive of which an engine needs a few DLLs). Empty means everything.
    #[serde(default)]
    pub only: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unpack {
    /// Keep the file as downloaded.
    #[default]
    None,
    Zip,
    /// A .tar.gz whose single top-level folder is dropped.
    Targz,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("invalid manifest: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid manifest: {0}")]
    Invalid(String),
    #[error("no engine named {0} in the manifest")]
    UnknownEngine(String),
    #[error("{engine} has no build for {platform}{variant}")]
    NoBuild { engine: String, platform: String, variant: String },
}

/// The manifest shipped with this build.
pub const BUNDLED: &str = include_str!("../engines.toml");

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let m: Manifest = toml::from_str(text)?;
        m.validate()?;
        Ok(m)
    }

    pub fn bundled() -> Self {
        Self::parse(BUNDLED).expect("the bundled manifest is valid")
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        let mut ids = std::collections::HashSet::new();
        for e in &self.engines {
            if !ids.insert(e.id.as_str()) {
                return Err(ManifestError::Invalid(format!("duplicate engine {}", e.id)));
            }
            if e.artifacts.is_empty() {
                return Err(ManifestError::Invalid(format!("engine {} has no artifacts", e.id)));
            }
            for a in &e.artifacts {
                let ok_hash = a.sha256.len() == 64 && a.sha256.bytes().all(|b| b.is_ascii_hexdigit());
                if !ok_hash {
                    return Err(ManifestError::Invalid(format!("{} has no valid sha256", a.name)));
                }
                if !a.url.starts_with("https://") && !a.url.starts_with("http://127.0.0.1") {
                    return Err(ManifestError::Invalid(format!("{} must be fetched over https", a.name)));
                }
                if a.name.contains(['/', '\\']) || a.name.is_empty() {
                    return Err(ManifestError::Invalid(format!("{} is not a plain file name", a.name)));
                }
            }
        }
        Ok(())
    }

    pub fn engine(&self, id: &str) -> Result<&EngineSpec, ManifestError> {
        self.engines.iter().find(|e| e.id == id).ok_or_else(|| ManifestError::UnknownEngine(id.to_string()))
    }
}

/// The platform string of the machine this build runs on.
pub fn host_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Maps a manifest binary name to the file name on `os` (the values of `std::env::consts::OS`).
pub fn binary_file_name(binary: &str, os: &str) -> String {
    if let Some(stem) = binary.strip_suffix(".dll") {
        return match os {
            "windows" => binary.to_string(),
            "macos" => format!("lib{stem}.dylib"),
            _ => format!("lib{stem}.so"),
        };
    }
    if os == "windows" && !binary.ends_with(".exe") { format!("{binary}.exe") } else { binary.to_string() }
}

/// The first variant `spec` lists for this machine's platform, if it has any.
pub fn host_platform_first_variant(spec: &EngineSpec) -> Option<String> {
    let platform = host_platform();
    spec.artifacts.iter().find(|a| a.platform == platform).map(|a| a.variant.clone())
}

impl EngineSpec {
    /// The artifacts to install for a platform. With no variant given, the first variant listed for it wins.
    pub fn select(&self, platform: &str, variant: Option<&str>) -> Result<Vec<&Artifact>, ManifestError> {
        let on_platform: Vec<&Artifact> = self.artifacts.iter().filter(|a| a.platform == platform).collect();
        let chosen = match variant {
            Some(v) => v.to_string(),
            None => on_platform.first().map(|a| a.variant.clone()).unwrap_or_default(),
        };
        let set: Vec<&Artifact> = on_platform.into_iter().filter(|a| a.variant == chosen).collect();
        if set.is_empty() {
            return Err(ManifestError::NoBuild {
                engine: self.id.clone(),
                platform: platform.to_string(),
                variant: variant.map(|v| format!(" ({v})")).unwrap_or_default(),
            });
        }
        Ok(set)
    }

    /// The file to look for after unpacking. A `.dll` names a shared library by its Windows name and becomes
    /// `lib<name>.dylib` on macOS and `lib<name>.so` on Linux; any other name gets `.exe` on Windows.
    pub fn binary_name(&self) -> String {
        binary_file_name(&self.binary, std::env::consts::OS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_name_follows_the_platform() {
        assert_eq!(binary_file_name("transcribe.dll", "windows"), "transcribe.dll");
        assert_eq!(binary_file_name("transcribe.dll", "macos"), "libtranscribe.dylib");
        assert_eq!(binary_file_name("transcribe.dll", "linux"), "libtranscribe.so");
        assert_eq!(binary_file_name("llama-server", "windows"), "llama-server.exe");
        assert_eq!(binary_file_name("llama-server", "macos"), "llama-server");
    }

    const GOOD: &str = r#"
[[engine]]
id = "demo"
version = "1"
binary = "demo-server"
[[engine.artifact]]
platform = "linux-x86_64"
variant = "cpu"
name = "demo.zip"
url = "https://example.com/demo.zip"
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
size = 3
unpack = "zip"
[[engine.artifact]]
platform = "linux-x86_64"
variant = "cuda"
name = "demo-cuda.zip"
url = "https://example.com/demo-cuda.zip"
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
size = 3
"#;

    #[test]
    fn selects_by_platform_and_variant() {
        let m = Manifest::parse(GOOD).unwrap();
        let e = m.engine("demo").unwrap();
        assert_eq!(e.select("linux-x86_64", None).unwrap()[0].variant, "cpu");
        assert_eq!(e.select("linux-x86_64", Some("cuda")).unwrap()[0].name, "demo-cuda.zip");
        assert!(e.select("windows-x86_64", None).is_err());
        assert!(m.engine("nope").is_err());
    }

    #[test]
    fn rejects_unpinned_or_unsafe_entries() {
        assert!(Manifest::parse(&GOOD.replace("ba7816bf", "zz7816bf")).is_err());
        assert!(Manifest::parse(&GOOD.replace("https://example.com/demo.zip", "http://example.com/demo.zip")).is_err());
        assert!(Manifest::parse(&GOOD.replace("name = \"demo.zip\"", "name = \"../demo.zip\"")).is_err());
    }

    #[test]
    fn bundled_manifest_is_valid() {
        let m = Manifest::bundled();
        assert!(m.engine("llama-cpp").is_ok());
    }
}
