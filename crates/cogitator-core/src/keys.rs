use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use subtle::ConstantTimeEq;

mod share;
pub use share::*;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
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
    #[error("invalid share input")]
    InvalidShareInput,
    #[error("invalid or expired invite")]
    InvalidInvite,
    #[error("existing_person_grants: omit grants when inviting an existing person")]
    ExistingPersonGrants,
    #[error("five requests are already pending")]
    TooManyRequests,
    #[error("no such pending request")]
    RequestNotFound,
    #[error("approval needs a role or model grant")]
    GrantRequired,
    #[error("that grant is already shared")]
    AlreadyGranted,
}

/// Stores only a SHA-256 of each secret. Secrets carry 256 bits of randomness, so a fast hash is sufficient.
#[derive(Debug)]
pub struct KeyStore {
    path: PathBuf,
    data: share::Data,
    pending_seen: std::collections::BTreeMap<String, share::PendingSeen>,
    #[cfg(test)]
    writes: usize,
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
        let mut data = match std::fs::read_to_string(path) {
            Ok(text) => share::Data::read(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => share::Data::default(),
            Err(e) => return Err(e.into()),
        };
        data.migrate();
        Ok(Self {
            path: path.to_path_buf(),
            data,
            pending_seen: Default::default(),
            #[cfg(test)]
            writes: 0,
        })
    }

    pub fn reload(&mut self) -> Result<(), KeyError> {
        self.data = Self::open(&self.path)?.data;
        Ok(())
    }

    pub fn list(&self) -> &[KeyRecord] {
        &self.data.keys
    }

    /// Returns the secret once; it is never stored.
    pub fn create(&mut self, name: &str, scope: Scope) -> Result<String, KeyError> {
        self.create_with_class(name, scope, Class::Normal)
    }

    pub fn create_with_class(&mut self, name: &str, scope: Scope, class: Class) -> Result<String, KeyError> {
        if scope == Scope::Share {
            return Err(KeyError::EmptyShare);
        }
        let (secret, record) = new_key(name, scope, class)?;
        self.update(|data| {
            data.keys.push(record);
            Ok(())
        })?;
        Ok(secret)
    }

    pub fn revoke(&mut self, id: &str) -> Result<(), KeyError> {
        self.update(|data| {
            let rec = data.keys.iter_mut().find(|r| r.id == id).ok_or_else(|| KeyError::NotFound(id.to_string()))?;
            rec.revoked = true;
            Ok(())
        })
    }

    pub fn verify(&self, secret: &str) -> Option<&KeyRecord> {
        let h = hash_secret(secret);
        self.data.keys
            .iter()
            .find(|r| !r.revoked && bool::from(r.hash.as_bytes().ct_eq(h.as_bytes())))
    }

    fn update<T>(&mut self, edit: impl FnOnce(&mut share::Data) -> Result<T, KeyError>) -> Result<T, KeyError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // CLI and gateway writers must reload under the same lock to preserve concurrent edits.
        let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut data = Self::open(&self.path)?.data;
        let result = edit(&mut data)?;
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(&data)?)?;
        std::fs::rename(&tmp, &self.path)?;
        #[cfg(test)]
        {
            self.writes += 1;
        }
        self.data = data;
        Ok(result)
    }
}

fn random_hex<const N: usize>() -> Result<String, KeyError> {
    let mut raw = [0u8; N];
    getrandom::fill(&mut raw).map_err(|e| KeyError::Random(e.to_string()))?;
    Ok(hex::encode(raw))
}

fn new_key(name: &str, scope: Scope, class: Class) -> Result<(String, KeyRecord), KeyError> {
    let secret = format!("cog_{}", random_hex::<32>()?);
    let hash = hash_secret(&secret);
    let record = KeyRecord {
        id: hash[..if scope == Scope::Share { 24 } else { 12 }].to_string(),
        name: name.to_string(),
        scope,
        class,
        models: Vec::new(),
        prefix: if scope == Scope::Share { String::new() } else { secret[..10].to_string() },
        hash,
        created: now(),
        revoked: false,
        person: None,
        last_seen: None,
        access_token: None,
    };
    Ok((secret, record))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn temp_store() -> (KeyStore, PathBuf) {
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
        records["keys"][0].as_object_mut().unwrap().remove("class");
        std::fs::write(&path, serde_json::to_vec(&records["keys"]).unwrap()).unwrap();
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
        assert_eq!(stale.person(&id).unwrap().grants(|_| false)[0].class, Class::Low);
        stale.set_share_models(&id, vec![model(Class::Normal)]).unwrap();
        assert_eq!(stale.person(&id).unwrap().grants(|_| false)[0].class, Class::Normal);
        assert!(stale.verify(&other).is_some());

        store.revoke(&id).unwrap();
        assert!(store.verify(&secret).is_none());
        assert_eq!(store.person(&id).unwrap().grants(|_| false)[0].class, Class::Normal);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_shares_migrate_without_changing_their_secrets_or_combining_names() {
        let (mut store, dir) = temp_store();
        let first = store.create("guest", Scope::Infer).unwrap();
        let second = store.create("guest", Scope::Infer).unwrap();
        let path = dir.join("keys.json");
        let mut keys = serde_json::to_value(store.list()).unwrap();
        keys[0]["scope"] = serde_json::json!("share");
        keys[0]["models"] = serde_json::json!([{"id": "chat", "class": "low"}]);
        keys[1]["scope"] = serde_json::json!("share");
        keys[1]["models"] = serde_json::json!([{"id": "private", "class": "normal"}]);
        std::fs::write(&path, serde_json::to_vec(&keys).unwrap()).unwrap();
        let mut store = KeyStore::open(&path).unwrap();
        let a = store.verify(&first).unwrap().person.clone().unwrap();
        let b = store.verify(&second).unwrap().person.clone().unwrap();
        assert_ne!(a, b);
        assert!(matches!(store.share_id("guest"), Err(KeyError::AmbiguousShare)));
        store.seen(&a, None).unwrap();
        let store = KeyStore::open(&path).unwrap();
        assert_eq!(store.person(&a).unwrap().grants(|id| id == "chat")[0].kind, GrantKind::Role);
        assert_eq!(store.person(&b).unwrap().grants(|_| false)[0].id, "private");
        assert!(store.verify(&first).unwrap().models.is_empty());
        assert!(store.verify(&second).is_some());
        std::fs::remove_dir_all(&dir).ok();
    }
}
