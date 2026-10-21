use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyRecord {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    #[serde(default)]
    pub class: Class,
    pub prefix: String,
    pub hash: String,
    pub created: u64,
    #[serde(default)]
    pub revoked: bool,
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

    /// Returns the secret once; it is never stored.
    pub fn create(&mut self, name: &str, scope: Scope) -> Result<String, KeyError> {
        self.create_with_class(name, scope, Class::Normal)
    }

    pub fn create_with_class(&mut self, name: &str, scope: Scope, class: Class) -> Result<String, KeyError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| KeyError::Random(e.to_string()))?;
        let secret = format!("cog_{}", hex::encode(raw));
        let id = hex::encode(&Sha256::digest(secret.as_bytes())[..6]);
        self.records.push(KeyRecord {
            id,
            name: name.to_string(),
            scope,
            class,
            prefix: secret[..10].to_string(),
            hash: hash_secret(&secret),
            created: now(),
            revoked: false,
        });
        self.save()?;
        Ok(secret)
    }

    pub fn revoke(&mut self, id: &str) -> Result<(), KeyError> {
        let rec = self
            .records
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| KeyError::NotFound(id.to_string()))?;
        rec.revoked = true;
        self.save()
    }

    pub fn verify(&self, secret: &str) -> Option<&KeyRecord> {
        let h = hash_secret(secret);
        self.records
            .iter()
            .find(|r| !r.revoked && bool::from(r.hash.as_bytes().ct_eq(h.as_bytes())))
    }

    fn save(&self) -> Result<(), KeyError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.records)?)?;
        std::fs::rename(&tmp, &self.path)?;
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
        let interactive = store.create_with_class("person", Scope::Infer, Class::Interactive).unwrap();
        let store = KeyStore::open(&path).unwrap();
        assert_eq!(store.verify(&interactive).unwrap().class, Class::Interactive);
        assert_eq!(Class::default(), Class::Normal);
        assert_eq!(serde_json::to_string(&Class::Interactive).unwrap(), "\"interactive\"");
        std::fs::remove_dir_all(&dir).ok();
    }
}
