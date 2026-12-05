use super::{
    Class, KeyError, KeyRecord, KeyStore, Scope, ShareModel, hash_secret, new_key, now, random_hex,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use subtle::ConstantTimeEq;

const DAY: u64 = 24 * 60 * 60;
const WEEK: u64 = 7 * DAY;
const MINUTE: u64 = 60;
const MAX_PENDING_MINUTES: usize = (DAY / MINUTE) as usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantKind {
    Role,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareGrant {
    pub id: String,
    pub kind: GrantKind,
    #[serde(default = "low")]
    pub class: Class,
}

fn low() -> Class {
    Class::Low
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SharePerson {
    pub name: String,
    grants: Vec<ShareGrant>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    legacy: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    revoked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    usage: Vec<Usage>,
}

impl SharePerson {
    fn new(name: String, grants: Vec<ShareGrant>, legacy: bool) -> Self {
        Self {
            name,
            grants,
            legacy,
            revoked: false,
            usage: Vec::new(),
        }
    }

    pub fn grants(&self, is_role: impl Fn(&str) -> bool) -> Vec<ShareGrant> {
        self.grants
            .iter()
            .filter(|grant| {
                grant.class != Class::Interactive
                    && valid_share_text(&grant.id, 256)
                    && self
                        .grants
                        .iter()
                        .filter(|entry| entry.id == grant.id && entry.kind == grant.kind)
                        .count()
                        == 1
            })
            .map(|grant| {
                let mut grant = grant.clone();
                if self.legacy && is_role(&grant.id) {
                    grant.kind = GrantKind::Role;
                }
                grant
            })
            .collect()
    }

    pub fn usage(&self, grant: &ShareGrant) -> [u64; 2] {
        let now = now();
        let Some(usage) = self
            .usage
            .iter()
            .find(|u| u.kind == grant.kind && u.id == grant.id)
        else {
            return [0, 0];
        };
        let count = |window| {
            usage
                .counts
                .range(now.saturating_sub(window - 1)..=now)
                .map(|(_, count)| count)
                .sum()
        };
        [count(DAY), count(WEEK)]
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Usage {
    kind: GrantKind,
    id: String,
    counts: BTreeMap<u64, u64>,
}

#[derive(Debug)]
pub(super) struct PendingSeen {
    person: String,
    written_at: Option<u64>,
    seen_at: Option<u64>,
    counts: BTreeMap<u64, HashMap<(GrantKind, String), u64>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Invite {
    hash: String,
    person: String,
    url: String,
    expires_at: u64,
}

#[derive(Serialize)]
pub struct IssuedInvite {
    pub code: String,
    pub expires_at: u64,
}

pub struct ClaimedInvite {
    pub person_id: String,
    pub url: String,
    invite: Invite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestState {
    Pending,
    Approved,
    Denied,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareRequest {
    pub id: String,
    pub want: String,
    pub note: Option<String>,
    pub state: RequestState,
    pub owner_note: Option<String>,
    pub grant: Option<ShareGrant>,
    pub created: u64,
    pub decided_at: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredRequest {
    person: String,
    #[serde(flatten)]
    request: ShareRequest,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Data {
    pub(super) keys: Vec<KeyRecord>,
    #[serde(default)]
    people: BTreeMap<String, SharePerson>,
    #[serde(default)]
    invites: Vec<Invite>,
    #[serde(default)]
    requests: Vec<StoredRequest>,
}

impl Data {
    pub(super) fn read(text: &str) -> Result<Self, serde_json::Error> {
        if text.trim_start().starts_with('[') {
            Ok(Self {
                keys: serde_json::from_str(text)?,
                ..Self::default()
            })
        } else {
            serde_json::from_str(text)
        }
    }

    pub(super) fn migrate(&mut self) {
        for device in self
            .keys
            .iter_mut()
            .filter(|key| key.scope == Scope::Share && key.person.is_none())
        {
            let mut models = std::mem::take(&mut device.models);
            let mut ids = HashSet::new();
            models.retain(|model| ids.insert(model.id.clone()));
            let grants = legacy_grants(models);
            device.person = Some(device.id.clone());
            device.prefix.clear();
            self.people.insert(
                device.id.clone(),
                SharePerson::new(device.name.clone(), grants, true),
            );
        }
    }

    fn person_id<'a>(&'a self, reference: &str) -> Result<&'a str, KeyError> {
        if let Some((id, _)) = self.people.get_key_value(reference) {
            return Ok(id);
        }
        let mut matches = self.people.iter().filter(|(_, p)| p.name == reference);
        let (id, _) = matches.next().ok_or(KeyError::ShareNotFound)?;
        if matches.next().is_some() {
            return Err(KeyError::AmbiguousShare);
        }
        Ok(id)
    }

    fn active_person(&mut self, id: &str) -> Result<&mut SharePerson, KeyError> {
        self.people
            .get_mut(id)
            .filter(|person| !person.revoked)
            .ok_or(KeyError::ShareNotFound)
    }
}

fn legacy_grants(models: Vec<ShareModel>) -> Vec<ShareGrant> {
    models
        .into_iter()
        .map(|model| ShareGrant {
            id: model.id,
            kind: GrantKind::Model,
            class: model.class,
        })
        .collect()
}

pub fn valid_share_text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn validate_grants(grants: &[ShareGrant]) -> Result<(), KeyError> {
    let mut ids = HashSet::new();
    for grant in grants {
        if grant.class == Class::Interactive {
            return Err(KeyError::InvalidShareClass);
        }
        if !valid_share_text(&grant.id, 256) || !ids.insert((grant.kind, &grant.id)) {
            return Err(KeyError::InvalidShareModel);
        }
    }
    Ok(())
}

impl KeyStore {
    pub fn people(&self) -> impl Iterator<Item = (&str, &SharePerson)> {
        self.data
            .people
            .iter()
            .map(|(id, person)| (id.as_str(), person))
    }

    pub fn person(&self, id: &str) -> Option<&SharePerson> {
        self.data.people.get(id).filter(|person| !person.revoked)
    }

    pub fn share_id(&self, reference: &str) -> Result<&str, KeyError> {
        self.data.person_id(reference)
    }

    pub fn devices<'a>(&'a self, person: &'a str) -> impl Iterator<Item = &'a KeyRecord> {
        self.data
            .keys
            .iter()
            .filter(move |device| device.person.as_deref() == Some(person))
    }

    pub fn create_share(
        &mut self,
        name: &str,
        models: Vec<ShareModel>,
    ) -> Result<String, KeyError> {
        let grants = legacy_grants(models);
        if grants.is_empty() {
            return Err(KeyError::EmptyShare);
        }
        validate_grants(&grants)?;
        let (secret, mut device) = new_key(name, Scope::Share, Class::Low)?;
        let id = device.id.clone();
        device.person = Some(id.clone());
        self.update(|data| {
            data.people
                .insert(id, SharePerson::new(name.to_string(), grants, true));
            data.keys.push(device);
            Ok(())
        })?;
        Ok(secret)
    }

    pub fn set_share_models(
        &mut self,
        reference: &str,
        models: Vec<ShareModel>,
    ) -> Result<(), KeyError> {
        if models.is_empty() {
            return Err(KeyError::EmptyShare);
        }
        self.set_grants(reference, legacy_grants(models), true)
    }

    pub fn set_grants(
        &mut self,
        reference: &str,
        grants: Vec<ShareGrant>,
        legacy: bool,
    ) -> Result<(), KeyError> {
        validate_grants(&grants)?;
        self.update(|data| {
            let id = data.person_id(reference)?.to_string();
            let person = data.active_person(&id)?;
            person.grants = grants;
            person.legacy = legacy;
            Ok(())
        })
    }

    pub fn edit_grant(
        &mut self,
        reference: &str,
        grant: ShareGrant,
        remove: bool,
        is_role: impl Fn(&str) -> bool,
    ) -> Result<(), KeyError> {
        validate_grants(std::slice::from_ref(&grant))?;
        self.update(|data| {
            let id = data.person_id(reference)?.to_string();
            let person = data.active_person(&id)?;
            edit_grant(person, &grant, remove, is_role);
            Ok(())
        })
    }

    pub fn issue_invite(
        &mut self,
        name: &str,
        grants: Vec<ShareGrant>,
        url: String,
        encoded_url: &str,
    ) -> Result<IssuedInvite, KeyError> {
        if !valid_share_text(name, 128) {
            return Err(KeyError::InvalidShareInput);
        }
        let code = format!("cgs1.{encoded_url}.{}", random_hex::<24>()?);
        let expires_at = now() + DAY;
        self.update(|data| {
            let person = match data.person_id(name) {
                Ok(id) => {
                    if !grants.is_empty() {
                        return Err(KeyError::ExistingPersonGrants);
                    }
                    let id = id.to_string();
                    data.active_person(&id)?;
                    id
                }
                Err(KeyError::ShareNotFound) => {
                    validate_grants(&grants)?;
                    let id = random_hex::<12>()?;
                    data.people.insert(
                        id.clone(),
                        SharePerson::new(name.to_string(), grants, false),
                    );
                    id
                }
                Err(err) => return Err(err),
            };
            data.invites.retain(|invite| invite.expires_at > now());
            data.invites.push(Invite {
                hash: hash_secret(&code),
                person,
                url,
                expires_at,
            });
            Ok(())
        })?;
        Ok(IssuedInvite { code, expires_at })
    }

    pub fn claim_invite(&mut self, code: &str) -> Result<ClaimedInvite, KeyError> {
        let hash = hash_secret(code);
        self.update(|data| {
            let mut matched = None;
            for (index, invite) in data.invites.iter().enumerate() {
                if bool::from(invite.hash.as_bytes().ct_eq(hash.as_bytes())) {
                    matched = Some(index);
                }
            }
            let index = matched
                .filter(|&index| data.invites[index].expires_at > now())
                .ok_or(KeyError::InvalidInvite)?;
            let invite = data.invites.swap_remove(index);
            data.active_person(&invite.person)
                .map_err(|_| KeyError::InvalidInvite)?;
            Ok(ClaimedInvite {
                person_id: invite.person.clone(),
                url: invite.url.clone(),
                invite,
            })
        })
    }

    pub fn restore_invite(&mut self, claim: ClaimedInvite) -> Result<(), KeyError> {
        self.update(|data| {
            if data.active_person(&claim.invite.person).is_ok() {
                data.invites.push(claim.invite);
            }
            Ok(())
        })
    }

    pub fn add_device(
        &mut self,
        person: &str,
        name: &str,
        access_token: Option<String>,
    ) -> Result<String, KeyError> {
        let (secret, mut device) = new_key(name, Scope::Share, Class::Low)?;
        device.person = Some(person.to_string());
        device.access_token = access_token;
        self.update(|data| {
            data.active_person(person)?;
            data.keys.push(device);
            Ok(secret)
        })
    }

    pub fn revoke_share(
        &mut self,
        reference: &str,
        device_id: Option<&str>,
    ) -> Result<Vec<String>, KeyError> {
        self.update(|data| {
            let id = data.person_id(reference)?.to_string();
            if device_id.is_none() {
                data.people.get_mut(&id).unwrap().revoked = true;
                data.invites.retain(|invite| invite.person != id);
            }
            let mut found = device_id.is_none();
            let mut tokens = Vec::new();
            for device in data
                .keys
                .iter_mut()
                .filter(|device| device.person.as_deref() == Some(&id))
            {
                if device_id.is_none_or(|selected| selected == device.id) {
                    found = true;
                    device.revoked = true;
                    tokens.extend(device.access_token.clone());
                }
            }
            if !found {
                return Err(KeyError::ShareNotFound);
            }
            Ok(tokens)
        })
    }

    pub fn finish_revocation(
        &mut self,
        person: &str,
        device_id: Option<&str>,
        deleted: &[String],
    ) -> Result<(), KeyError> {
        self.update(|data| {
            let Some(entry) = data.people.get(person) else {
                return Ok(());
            };
            data.keys.retain_mut(|device| {
                if device.person.as_deref() != Some(person)
                    || !device.revoked
                    || device_id.is_some_and(|id| id != device.id)
                {
                    return true;
                }
                if device
                    .access_token
                    .as_ref()
                    .is_some_and(|id| deleted.contains(id))
                {
                    device.access_token = None;
                }
                device.access_token.is_some()
            });
            if entry.revoked
                && !data
                    .keys
                    .iter()
                    .any(|device| device.person.as_deref() == Some(person))
            {
                data.people.remove(person);
                data.requests.retain(|request| request.person != person);
            }
            Ok(())
        })
    }

    pub fn seen(&mut self, device: &str, grant: Option<&ShareGrant>) -> Result<(), KeyError> {
        self.seen_at(device, grant, now())
    }

    fn seen_at(
        &mut self,
        device: &str,
        grant: Option<&ShareGrant>,
        now: u64,
    ) -> Result<(), KeyError> {
        let key = self
            .data
            .keys
            .iter()
            .find(|key| key.id == device && !key.revoked)
            .ok_or(KeyError::ShareNotFound)?;
        let person = key.person.as_ref().ok_or(KeyError::ShareNotFound)?;
        if grant.is_some()
            || key
                .last_seen
                .is_none_or(|seen| now.saturating_sub(seen) >= MINUTE)
        {
            let pending = self
                .pending_seen
                .entry(device.to_string())
                .or_insert_with(|| PendingSeen {
                    person: person.clone(),
                    written_at: key.last_seen,
                    seen_at: None,
                    counts: BTreeMap::new(),
                });
            pending.seen_at = Some(now);
            if let Some(grant) = grant {
                *pending
                    .counts
                    .entry(now / MINUTE * MINUTE)
                    .or_default()
                    .entry((grant.kind, grant.id.clone()))
                    .or_default() += 1;
                if pending.counts.len() > MAX_PENDING_MINUTES {
                    // Keep per-grant totals when a write outage outlasts the pending window.
                    let (_, oldest) = pending.counts.pop_first().unwrap();
                    let mut retained = pending.counts.first_entry().unwrap();
                    for (grant, count) in oldest {
                        *retained.get_mut().entry(grant).or_default() += count;
                    }
                }
            }
        }
        self.flush_seen_at(now, false)
    }

    pub fn flush_seen(&mut self, force: bool) -> Result<(), KeyError> {
        self.flush_seen_at(now(), force)
    }

    fn flush_seen_at(&mut self, now: u64, force: bool) -> Result<(), KeyError> {
        let due = |pending: &PendingSeen| {
            pending
                .written_at
                .is_none_or(|at| now.saturating_sub(at) >= MINUTE)
        };
        self.pending_seen
            .retain(|_, pending| pending.seen_at.is_some() || !due(pending));
        if !self
            .pending_seen
            .values()
            .any(|pending| pending.seen_at.is_some() && (force || due(pending)))
        {
            return Ok(());
        }
        let mut pending_seen = std::mem::take(&mut self.pending_seen);
        let result = self.update(|data| {
            for (device, pending) in &pending_seen {
                let Some(seen_at) = pending.seen_at.filter(|_| force || due(pending)) else {
                    continue;
                };
                if let Some(key) = data
                    .keys
                    .iter_mut()
                    .find(|key| &key.id == device && !key.revoked)
                    && key
                        .last_seen
                        .is_none_or(|seen| seen_at > seen && now.saturating_sub(seen) >= MINUTE)
                {
                    key.last_seen = Some(seen_at);
                }
                let Some(person) = data
                    .people
                    .get_mut(&pending.person)
                    .filter(|person| !person.revoked)
                else {
                    continue;
                };
                for usage in &mut person.usage {
                    usage.counts.retain(|at, _| now.saturating_sub(*at) < WEEK);
                }
                person.usage.retain(|usage| !usage.counts.is_empty());
                for (at, counts) in &pending.counts {
                    for ((kind, id), count) in counts {
                        if let Some(usage) = person
                            .usage
                            .iter_mut()
                            .find(|usage| usage.kind == *kind && usage.id == *id)
                        {
                            *usage.counts.entry(*at).or_default() += count;
                        } else {
                            person.usage.push(Usage {
                                kind: *kind,
                                id: id.clone(),
                                counts: BTreeMap::from([(*at, *count)]),
                            });
                        }
                    }
                }
            }
            Ok(())
        });
        if result.is_ok() {
            for pending in pending_seen
                .values_mut()
                .filter(|pending| force || due(pending))
            {
                if pending.seen_at.take().is_some() {
                    pending.written_at = Some(now);
                    pending.counts.clear();
                }
            }
        }
        self.pending_seen = pending_seen;
        result
    }

    pub fn requests<'a>(
        &'a self,
        person: Option<&'a str>,
    ) -> impl Iterator<Item = (&'a str, &'a ShareRequest)> {
        self.data
            .requests
            .iter()
            .filter(move |request| person.is_none_or(|id| id == request.person))
            .map(|request| (request.person.as_str(), &request.request))
    }

    pub fn request(
        &mut self,
        person: &str,
        device: &str,
        want: String,
        note: Option<String>,
        grant: Option<ShareGrant>,
        is_role: impl Fn(&str) -> bool,
    ) -> Result<ShareRequest, KeyError> {
        if !valid_share_text(&want, 256)
            || note
                .as_deref()
                .is_some_and(|note| !valid_share_text(note, 1024))
        {
            return Err(KeyError::InvalidShareInput);
        }
        self.update(|data| {
            if !data.keys.iter().any(|key| {
                key.id == device && !key.revoked && key.person.as_deref() == Some(person)
            }) {
                return Err(KeyError::ShareNotFound);
            }
            let shared = data.active_person(person)?.grants(is_role);
            if grant.as_ref().is_some_and(|grant| {
                shared
                    .iter()
                    .any(|entry| entry.kind == grant.kind && entry.id == grant.id)
            }) {
                return Err(KeyError::AlreadyGranted);
            }
            if data
                .requests
                .iter()
                .filter(|request| {
                    request.person == person && request.request.state == RequestState::Pending
                })
                .count()
                >= 5
            {
                return Err(KeyError::TooManyRequests);
            }
            let request = ShareRequest {
                id: random_hex::<12>()?,
                want,
                note,
                state: RequestState::Pending,
                owner_note: None,
                grant,
                created: now(),
                decided_at: None,
            };
            data.requests.push(StoredRequest {
                person: person.to_string(),
                request: request.clone(),
            });
            Ok(request)
        })
    }

    pub fn decide(
        &mut self,
        id: &str,
        approval: Option<(Class, Option<ShareGrant>)>,
        note: Option<String>,
        is_role: impl Fn(&str) -> bool,
    ) -> Result<ShareRequest, KeyError> {
        if note
            .as_deref()
            .is_some_and(|note| !valid_share_text(note, 1024))
        {
            return Err(KeyError::InvalidShareInput);
        }
        self.update(|data| {
            let index = data
                .requests
                .iter()
                .position(|request| {
                    request.request.id == id && request.request.state == RequestState::Pending
                })
                .ok_or(KeyError::RequestNotFound)?;
            let mut request = data.requests[index].request.clone();
            if let Some((class, selected)) = approval {
                let mut grant = request.grant.or(selected).ok_or(KeyError::GrantRequired)?;
                grant.class = class;
                validate_grants(std::slice::from_ref(&grant))?;
                let person = data.requests[index].person.clone();
                edit_grant(data.active_person(&person)?, &grant, false, is_role);
                request.grant = Some(grant);
                request.state = RequestState::Approved;
            } else {
                request.owner_note = note;
                request.state = RequestState::Denied;
            }
            request.decided_at = Some(now());
            data.requests[index].request = request.clone();
            Ok(request)
        })
    }
}

fn edit_grant(
    person: &mut SharePerson,
    grant: &ShareGrant,
    remove: bool,
    is_role: impl Fn(&str) -> bool,
) {
    person.grants = person.grants(is_role);
    person.legacy = false;
    if let Some(index) = person
        .grants
        .iter()
        .position(|item| item.kind == grant.kind && item.id == grant.id)
    {
        if remove {
            person.grants.remove(index);
        } else {
            person.grants[index] = grant.clone();
        }
    } else if !remove {
        person.grants.push(grant.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::tests::temp_store;

    #[test]
    fn migration_keeps_the_first_grant_for_each_legacy_model() {
        let (_, dir) = temp_store();
        let path = dir.join("keys.json");
        let (_, mut legacy) = new_key("guest", Scope::Share, Class::Low).unwrap();
        legacy.models = vec![
            ShareModel {
                id: "chat".into(),
                class: Class::Low,
            },
            ShareModel {
                id: "other".into(),
                class: Class::Normal,
            },
            ShareModel {
                id: "chat".into(),
                class: Class::Normal,
            },
        ];
        let expected = legacy_grants(legacy.models[..2].to_vec());
        let person = legacy.id.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, serde_json::to_vec(&[legacy]).unwrap()).unwrap();
        let mut store = KeyStore::open(&path).unwrap();
        store.create("other key", Scope::Infer).unwrap();
        let saved = KeyStore::open(&path).unwrap();
        let grants = &saved.person(&person).unwrap().grants;
        assert_eq!(grants, &expected);
        validate_grants(grants).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restoring_an_invite_skips_a_revoked_person() {
        let (mut store, dir) = temp_store();
        let invite = store
            .issue_invite(
                "guest",
                vec![],
                "https://share.example.invalid".into(),
                "host",
            )
            .unwrap();
        let claim = store.claim_invite(&invite.code).unwrap();
        let path = dir.join("keys.json");
        let mut revoker = KeyStore::open(&path).unwrap();
        revoker.revoke_share(&claim.person_id, None).unwrap();
        store.restore_invite(claim).unwrap();
        assert!(KeyStore::open(&path).unwrap().data.invites.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finishing_a_device_revoke_after_full_revocation_is_already_done() {
        let (mut device_store, dir) = temp_store();
        let secret = device_store
            .create_share(
                "guest",
                vec![ShareModel {
                    id: "chat".into(),
                    class: Class::Low,
                }],
            )
            .unwrap();
        let device = device_store.verify(&secret).unwrap().id.clone();
        let person = device_store.share_id("guest").unwrap().to_string();
        let mut full_store = KeyStore::open(&dir.join("keys.json")).unwrap();
        device_store.revoke_share(&person, Some(&device)).unwrap();
        full_store.revoke_share(&person, None).unwrap();
        full_store.finish_revocation(&person, None, &[]).unwrap();
        device_store
            .finish_revocation(&person, Some(&device), &[])
            .unwrap();
        assert!(device_store.person(&person).is_none());
        assert!(device_store.verify(&secret).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn share_usage_writes_at_most_once_a_minute_and_flushes_on_shutdown() {
        let (mut store, dir) = temp_store();
        let model = ShareModel {
            id: "chat".into(),
            class: Class::Low,
        };
        let secret = store.create_share("guest", vec![model]).unwrap();
        let device = store.verify(&secret).unwrap().id.clone();
        let grant = store.person(&device).unwrap().grants(|_| false).remove(0);
        let start = (now() - 3 * MINUTE) / MINUTE * MINUTE + 30;
        let writes = store.writes;
        store.seen_at(&device, Some(&grant), start).unwrap();
        for offset in 1..MINUTE {
            store.seen_at(&device, None, start + offset).unwrap();
            store
                .seen_at(&device, Some(&grant), start + offset)
                .unwrap();
        }
        store.reload().unwrap();
        assert_eq!(store.writes - writes, 1);
        assert_eq!(store.verify(&secret).unwrap().last_seen, Some(start));
        assert_eq!(store.person(&device).unwrap().usage(&grant), [1, 1]);

        store.flush_seen_at(start + MINUTE, false).unwrap();
        assert_eq!(store.writes - writes, 2);
        assert_eq!(
            store.verify(&secret).unwrap().last_seen,
            Some(start + MINUTE - 1)
        );
        assert_eq!(store.person(&device).unwrap().usage(&grant), [60, 60]);
        assert_eq!(store.person(&device).unwrap().usage[0].counts.len(), 2);
        store
            .seen_at(&device, Some(&grant), start + MINUTE + 1)
            .unwrap();
        assert_eq!(store.writes - writes, 2);

        store.flush_seen_at(start + MINUTE + 1, true).unwrap();
        assert_eq!(store.writes - writes, 3);
        let saved = KeyStore::open(&dir.join("keys.json")).unwrap();
        assert_eq!(saved.person(&device).unwrap().usage(&grant), [61, 61]);
        assert_eq!(
            saved.verify(&secret).unwrap().last_seen,
            Some(start + MINUTE - 1)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pending_usage_folds_oldest_minutes_without_losing_grant_counts() {
        let (mut store, dir) = temp_store();
        let secret = store
            .create_share(
                "guest",
                vec![ShareModel {
                    id: "chat".into(),
                    class: Class::Low,
                }],
            )
            .unwrap();
        let device = store.verify(&secret).unwrap().id.clone();
        let grant = store.person(&device).unwrap().grants(|_| false).remove(0);
        let role = ShareGrant {
            kind: GrantKind::Role,
            ..grant.clone()
        };
        let lock = dir.join("keys.lock");
        std::fs::remove_file(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        let start = now() / MINUTE * MINUTE;
        let minutes = MAX_PENDING_MINUTES as u64 + 2;
        for offset in 0..minutes {
            let at = start + offset * MINUTE;
            assert!(matches!(
                store.seen_at(&device, Some(&grant), at),
                Err(KeyError::Io(_))
            ));
            if offset < 2 {
                assert!(matches!(
                    store.seen_at(&device, Some(&role), at),
                    Err(KeyError::Io(_))
                ));
            }
        }

        let counts = &store.pending_seen[&device].counts;
        assert_eq!(counts.len(), MAX_PENDING_MINUTES);
        let (oldest_at, oldest) = counts.first_key_value().unwrap();
        assert_eq!(*oldest_at, start + 2 * MINUTE);
        assert_eq!(oldest[&(grant.kind, grant.id)], 3);
        assert_eq!(oldest[&(role.kind, role.id)], 2);

        std::fs::remove_dir(&lock).unwrap();
        store.flush_seen_at(start + minutes * MINUTE, true).unwrap();
        let saved = KeyStore::open(&dir.join("keys.json")).unwrap();
        let totals: HashMap<_, u64> = saved
            .person(&device)
            .unwrap()
            .usage
            .iter()
            .map(|usage| (usage.kind, usage.counts.values().sum()))
            .collect();
        assert_eq!(
            totals,
            HashMap::from([(GrantKind::Model, minutes), (GrantKind::Role, 2)])
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
