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
}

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
    fn rejects_unpinned_or_unsafe_entries() {
        let bad_rev = BUNDLED.replacen("a460791dd9bfcea0a146603f683c7c8937552785", "main", 1);
        assert!(Catalog::parse(&bad_rev).is_err());
        let bad_path = BUNDLED.replacen("mmproj-BF16.gguf", "../mmproj-BF16.gguf", 1);
        assert!(Catalog::parse(&bad_path).is_err());
        let bad_hash = BUNDLED.replacen("df0fd4ee", "zz0fd4ee", 1);
        assert!(Catalog::parse(&bad_hash).is_err());
    }
}
