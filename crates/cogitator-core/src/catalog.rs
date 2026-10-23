//! The pinned model catalog: which models Cogitator knows, at which exact commit, with which file hashes.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Catalog {
    #[serde(default, rename = "model")]
    pub models: Vec<CatalogModel>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CatalogModel {
    pub id: String,
    pub title: String,
    /// `text`, `embedding`, `vision` or `speech`.
    pub kind: String,
    /// `hf:<owner>/<repo>`.
    pub source: String,
    /// The exact commit the hashes were taken at.
    pub revision: String,
    pub license: String,
    /// The model this one was derived from.
    pub base: String,
    /// Who made these weights and what that means for trust.
    pub provenance: String,
    /// VRAM the ledger should reserve; 0 for a model that runs on the CPU.
    pub memory_mb: u64,
    /// Where an owner-added entry came from (the page it was resolved from); absent for the shipped catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// For an embedding model: the length of the vector it returns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<u32>,
    /// For an embedding model: the text put before a search query and before a stored document, empty when it wants none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub document_prefix: String,
    #[serde(default, rename = "file")]
    pub files: Vec<CatalogFile>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CatalogFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    /// `model` for the weights, `mmproj` for a vision projector.
    pub role: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("invalid catalog: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid catalog: {0}")]
    Invalid(String),
    #[error("no model named {0} in the catalog")]
    Unknown(String),
    #[error("cannot save the local catalog: {0}")]
    Io(String),
}

/// Pinned entries the owner added from the UI, kept beside the data folder so the shipped catalog stays untouched.
pub const LOCAL_FILE: &str = "catalog.local.toml";

pub const BUNDLED: &str = include_str!("../catalog.toml");

impl Catalog {
    pub fn parse(text: &str) -> Result<Self, CatalogError> {
        let c: Catalog = toml::from_str(text)?;
        c.validate()?;
        Ok(c)
    }

    pub fn bundled() -> Self {
        Self::parse(BUNDLED).expect("the bundled catalog is valid")
    }

    /// The shipped catalog plus the owner's own pinned entries from `catalog.local.toml`. A local entry that is
    /// malformed, or reuses a shipped id, is skipped rather than failing the host.
    pub fn for_data(data_dir: &std::path::Path) -> Self {
        let mut all = Self::bundled();
        if let Some(local) = Self::local_entries(data_dir) {
            for m in local {
                if all.models.iter().any(|x| x.id == m.id) {
                    continue;
                }
                all.models.push(m);
            }
        }
        all
    }

    fn local_entries(data_dir: &std::path::Path) -> Option<Vec<CatalogModel>> {
        let text = std::fs::read_to_string(data_dir.join(LOCAL_FILE)).ok()?;
        let parsed: Catalog = toml::from_str(&text).ok()?;
        // Validate entry by entry so one bad entry does not hide the rest.
        Some(parsed.models.into_iter().filter(|m| Catalog { models: vec![m.clone()] }.validate().is_ok()).collect())
    }

    /// Adds an owner-pinned entry. The entry is validated like a shipped one and may not reuse an existing id.
    pub fn add_local(data_dir: &std::path::Path, entry: CatalogModel) -> Result<(), CatalogError> {
        Catalog { models: vec![entry.clone()] }.validate()?;
        if Self::for_data(data_dir).models.iter().any(|m| m.id == entry.id) {
            return Err(CatalogError::Invalid(format!("{} is already in the catalog", entry.id)));
        }
        let mut local = Self::local_entries(data_dir).unwrap_or_default();
        local.push(entry);
        let text = toml::to_string_pretty(&Catalog { models: local }).map_err(|e| CatalogError::Io(e.to_string()))?;
        std::fs::create_dir_all(data_dir).map_err(|e| CatalogError::Io(e.to_string()))?;
        let target = data_dir.join(LOCAL_FILE);
        let tmp = target.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| CatalogError::Io(e.to_string()))?;
        std::fs::rename(&tmp, &target).map_err(|e| CatalogError::Io(e.to_string()))
    }

    pub fn validate(&self) -> Result<(), CatalogError> {
        let mut ids = std::collections::HashSet::new();
        for m in &self.models {
            if !ids.insert(m.id.as_str()) {
                return Err(CatalogError::Invalid(format!("duplicate model {}", m.id)));
            }
            if !m.source.starts_with("hf:") || m.source.matches('/').count() != 1 {
                return Err(CatalogError::Invalid(format!("{} needs a source of the form hf:owner/repo", m.id)));
            }
            if m.revision.len() != 40 || !m.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(CatalogError::Invalid(format!("{} is not pinned to a full commit hash", m.id)));
            }
            if m.files.is_empty() || !m.files.iter().any(|f| f.role == "model") {
                return Err(CatalogError::Invalid(format!("{} needs at least one model file", m.id)));
            }
            for f in &m.files {
                let ok = f.sha256.len() == 64 && f.sha256.bytes().all(|b| b.is_ascii_hexdigit());
                if !ok {
                    return Err(CatalogError::Invalid(format!("{} has no valid sha256", f.path)));
                }
                if f.path.contains("..") || f.path.starts_with('/') || f.path.contains('\\') {
                    return Err(CatalogError::Invalid(format!("{} is not a safe relative path", f.path)));
                }
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<&CatalogModel, CatalogError> {
        self.models.iter().find(|m| m.id == id).ok_or_else(|| CatalogError::Unknown(id.to_string()))
    }
}

impl CatalogModel {
    pub fn repo(&self) -> &str {
        self.source.trim_start_matches("hf:")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_is_valid_and_pinned() {
        let c = Catalog::bundled();
        assert!(c.get("gemma-4-12b-uncensored").unwrap().provenance.contains("Third-party"));
        assert!(c.get("nope").is_err());
        assert!(c.models.iter().all(|m| m.files.iter().all(|f| f.size > 0)));
    }

    #[test]
    fn owner_entries_join_the_shipped_catalog_and_survive_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = Catalog::bundled().models[0].clone();
        entry.id = "my-model".into();
        entry.origin = Some("https://huggingface.co/some/where".into());
        Catalog::add_local(dir.path(), entry.clone()).unwrap();
        let merged = Catalog::for_data(dir.path());
        assert!(merged.get("my-model").is_ok());
        assert!(merged.get("gemma-4-e4b-it-qat").is_ok());
        assert_eq!(merged.get("my-model").unwrap().origin.as_deref(), Some("https://huggingface.co/some/where"));
        // The same id twice, or a shipped id, is refused.
        assert!(Catalog::add_local(dir.path(), entry).is_err());
        let mut clash = Catalog::bundled().models[0].clone();
        clash.origin = None;
        assert!(Catalog::add_local(dir.path(), clash).is_err());
    }

    #[test]
    fn a_bad_owner_entry_is_skipped_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LOCAL_FILE), "[[model]]
id = \"x\"
title = \"x\"
kind = \"text\"
source = \"hf:a/b\"
revision = \"main\"
license = \"mit\"
base = \"a\"
provenance = \"p\"
memory_mb = 1
").unwrap();
        let merged = Catalog::for_data(dir.path());
        assert!(merged.get("x").is_err());
        assert!(merged.get("gemma-4-e4b-it-qat").is_ok());
    }

    #[test]
    fn rejects_unpinned_or_unsafe_entries() {
        let bad_rev = BUNDLED.replacen("a460791dd9bfcea0a146603f683c7c8937552785", "main", 1);
        assert!(Catalog::parse(&bad_rev).is_err());
        let bad_path = BUNDLED.replacen("mmproj-BF16.gguf", "../mmproj-BF16.gguf", 1);
        assert!(Catalog::parse(&bad_path).is_err());
        let bad_hash = BUNDLED.replacen("df0fd4ee", "zz0fd4ee", 1);
        assert!(Catalog::parse(&bad_hash).is_err());
    }
}
