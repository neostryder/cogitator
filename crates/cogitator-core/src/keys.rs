use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Share,
    Infer,
    Manage,
    Admin,
}

impl Scope {
    /// Admin includes everything, manage includes infer.
    pub fn allows(self, needed: Scope) -> bool {
        self.rank() >= needed.rank()
    }
    fn rank(self) -> u8 {
        match self {
            Scope::Share => 0,
            Scope::Infer => 1,
            Scope::Manage => 2,
            Scope::Admin => 3,
        }
    }
}

/// How a client's work ranks against others. A low-class key never causes another model to be evicted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    Interactive,
    #[default]
    Normal,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareModel {
    pub id: String,
    pub class: Class,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyRecord {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    #[serde(default)]
    pub class: Class,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ShareModel>,
    pub prefix: String,
    pub hash: String,
    pub created: u64,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Serialize)]
pub struct ShareInfo<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub models: &'a [ShareModel],
    pub revoked: bool,
    pub created: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("key file is damaged: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("randomness unavailable: {0}")]
    Random(String),
    #[error("no key with id {0}")]
    NotFound(String),
    #[error("no share with the given name or id")]
    ShareNotFound,
    #[error("more than one share has that name; use an id")]
    AmbiguousShare,
    #[error("a share requires at least one model")]
    EmptyShare,
    #[error("share model ids must be nonempty, unique, and free of surrounding whitespace")]
    InvalidShareModel,
    #[error("share classes must be low or normal")]
    InvalidShareClass,
}

/// Stores only a SHA-256 of each secret. Secrets carry 256 bits of randomness, so a fast hash is sufficient.
#[derive(Debug)]
pub struct KeyStore {
    path: PathBuf,
    records: Vec<KeyRecord>,
}

fn hash_secret(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl KeyStore {
    pub fn open(path: &Path) -> Result<Self, KeyError> {
        let records = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path: path.to_path_buf(), records })
    }

    pub fn list(&self) -> &[KeyRecord] {
        &self.records
    }

    pub fn shares(&self) -> impl Iterator<Item = ShareInfo<'_>> {
        self.records.iter().filter(|r| r.scope == Scope::Share).map(|r| ShareInfo {
            id: &r.id,
            name: &r.name,
            models: &r.models,
            revoked: r.revoked,
            created: r.created,
        })
    }

    pub fn share_id(&self, reference: &str) -> Result<&str, KeyError> {
        let mut shares = self.shares();
        if let Some(share) = shares.find(|r| r.id == reference) {
            return Ok(share.id);
        }
        let mut named = self.shares().filter(|r| r.name == reference);
        let share = named.next().ok_or(KeyError::ShareNotFound)?;
        if named.next().is_some() {
            return Err(KeyError::AmbiguousShare);
        }
        Ok(share.id)
    }

    /// Returns the secret once; it is never stored.
    pub fn create(&mut self, name: &str, scope: Scope) -> Result<String, KeyError> {
        self.create_with_class(name, scope, Class::Normal)
    }

    pub fn create_with_class(&mut self, name: &str, scope: Scope, class: Class) -> Result<String, KeyError> {
        if scope == Scope::Share {
            return Err(KeyError::EmptyShare);
        }
        self.create_record(name, scope, class, Vec::new())
    }

    pub fn create_share(&mut self, name: &str, models: Vec<ShareModel>) -> Result<String, KeyError> {
        Self::validate_share_models(&models)?;
        self.create_record(name, Scope::Share, Class::Normal, models)
    }

    pub fn set_share_models(&mut self, id: &str, models: Vec<ShareModel>) -> Result<(), KeyError> {
        Self::validate_share_models(&models)?;
        self.update(|records| {
            let rec = records.iter_mut().find(|r| r.scope == Scope::Share && r.id == id).ok_or(KeyError::ShareNotFound)?;
            rec.models = models;
            Ok(())
        })
    }

    fn validate_share_models(models: &[ShareModel]) -> Result<(), KeyError> {
        if models.is_empty() {
            return Err(KeyError::EmptyShare);
        }
        let mut ids = std::collections::HashSet::new();
        for model in models {
            if model.class == Class::Interactive {
                return Err(KeyError::InvalidShareClass);
            }
            if model.id.is_empty() || model.id.trim() != model.id || !ids.insert(&model.id) {
                return Err(KeyError::InvalidShareModel);
            }
        }
        Ok(())
    }

    fn create_record(&mut self, name: &str, scope: Scope, class: Class, models: Vec<ShareModel>) -> Result<String, KeyError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| KeyError::Random(e.to_string()))?;
        let secret = format!("cog_{}", hex::encode(raw));
        let id = hex::encode(&Sha256::digest(secret.as_bytes())[..6]);
        self.update(|records| {
            records.push(KeyRecord {
                id,
                name: name.to_string(),
                scope,
                class,
                models,
                prefix: secret[..10].to_string(),
                hash: hash_secret(&secret),
                created: now(),
                revoked: false,
            });
            Ok(())
        })?;
        Ok(secret)
    }

    pub fn revoke(&mut self, id: &str) -> Result<(), KeyError> {
        self.update(|records| {
            let rec = records.iter_mut().find(|r| r.id == id).ok_or_else(|| KeyError::NotFound(id.to_string()))?;
            rec.revoked = true;
            Ok(())
        })
    }

    pub fn verify(&self, secret: &str) -> Option<&KeyRecord> {
        let h = hash_secret(secret);
        self.records
            .iter()
            .find(|r| !r.revoked && bool::from(r.hash.as_bytes().ct_eq(h.as_bytes())))
    }

    fn update(&mut self, edit: impl FnOnce(&mut Vec<KeyRecord>) -> Result<(), KeyError>) -> Result<(), KeyError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // CLI and gateway writers must reload under the same lock to preserve concurrent edits.
        let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut records = Self::open(&self.path)?.records;
        edit(&mut records)?;
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&records)?)?;
        std::fs::rename(&tmp, &self.path)?;
        self.records = records;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (KeyStore, PathBuf) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("cog-keys-{}-{}", std::process::id(), n));
        std::fs::remove_dir_all(&dir).ok();
        let path = dir.join("keys.json");
        (KeyStore::open(&path).unwrap(), dir)
    }

    #[test]
    fn create_verify_revoke_persist() {
        let (mut store, dir) = temp_store();
        let secret = store.create("augur", Scope::Infer).unwrap();
        assert!(secret.starts_with("cog_"));
        let rec = store.verify(&secret).expect("valid key");
        assert_eq!(rec.name, "augur");
        assert!(store.verify("cog_nope").is_none());

        let on_disk = std::fs::read_to_string(dir.join("keys.json")).unwrap();
        assert!(!on_disk.contains(&secret), "secret must not be stored");

        let reopened = KeyStore::open(&dir.join("keys.json")).unwrap();
        assert!(reopened.verify(&secret).is_some());

        let id = rec.id.clone();
        store.revoke(&id).unwrap();
        assert!(store.verify(&secret).is_none());
        assert!(matches!(store.revoke("zzz"), Err(KeyError::NotFound(_))));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn class_persists_and_defaults_to_normal() {
        let (mut store, dir) = temp_store();
        let low = store.create_with_class("scout", Scope::Infer, Class::Low).unwrap();
        let normal = store.create("augur", Scope::Infer).unwrap();
        let reopened = KeyStore::open(&dir.join("keys.json")).unwrap();
        assert_eq!(reopened.verify(&low).unwrap().class, Class::Low);
        assert_eq!(reopened.verify(&normal).unwrap().class, Class::Normal);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn scopes_nest() {
        assert!(Scope::Admin.allows(Scope::Manage));
        assert!(Scope::Manage.allows(Scope::Infer));
        assert!(Scope::Infer.allows(Scope::Share));
        assert!(!Scope::Share.allows(Scope::Infer));
        assert!(!Scope::Infer.allows(Scope::Manage));
    }

    #[test]
    fn legacy_keys_load_and_interactive_keys_round_trip() {
        let (mut store, dir) = temp_store();
        let legacy = store.create("legacy", Scope::Infer).unwrap();
        let path = dir.join("keys.json");
        let mut records: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        records[0].as_object_mut().unwrap().remove("class");
        std::fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
        let mut store = KeyStore::open(&path).unwrap();
        assert_eq!(store.verify(&legacy).unwrap().class, Class::Normal);
        assert!(store.verify(&legacy).unwrap().models.is_empty());
        let interactive = store.create_with_class("person", Scope::Infer, Class::Interactive).unwrap();
        let store = KeyStore::open(&path).unwrap();
        assert_eq!(store.verify(&interactive).unwrap().class, Class::Interactive);
        assert_eq!(Class::default(), Class::Normal);
        assert_eq!(serde_json::to_string(&Class::Interactive).unwrap(), "\"interactive\"");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn share_edits_validate_and_preserve_other_writers() {
        let (mut store, dir) = temp_store();
        let model = |class| ShareModel { id: "chat".into(), class };
        assert!(matches!(store.create("empty", Scope::Share), Err(KeyError::EmptyShare)));
        assert!(matches!(store.create_share("empty", vec![]), Err(KeyError::EmptyShare)));
        assert!(matches!(store.create_share("interactive", vec![model(Class::Interactive)]), Err(KeyError::InvalidShareClass)));
        assert!(matches!(store.create_share("duplicate", vec![model(Class::Low), model(Class::Normal)]), Err(KeyError::InvalidShareModel)));

        let secret = store.create_share("guest", vec![model(Class::Low)]).unwrap();
        let id = store.share_id("guest").unwrap().to_string();
        let mut stale = KeyStore::open(&dir.join("keys.json")).unwrap();
        let other = store.create("other", Scope::Infer).unwrap();
        assert!(matches!(stale.set_share_models(&id, vec![]), Err(KeyError::EmptyShare)));
        assert!(matches!(stale.set_share_models(&id, vec![model(Class::Interactive)]), Err(KeyError::InvalidShareClass)));
        assert_eq!(stale.verify(&secret).unwrap().models, [model(Class::Low)]);
        stale.set_share_models(&id, vec![model(Class::Normal)]).unwrap();
        assert_eq!(stale.verify(&secret).unwrap().models, [model(Class::Normal)]);
        assert!(stale.verify(&other).is_some());

        store.revoke(&id).unwrap();
        assert!(store.verify(&secret).is_none());
        assert_eq!(store.shares().next().unwrap().models, [model(Class::Normal)]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
