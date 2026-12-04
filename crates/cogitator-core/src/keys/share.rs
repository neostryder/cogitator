use super::{
    Class, KeyError, KeyRecord, KeyStore, Scope, ShareModel, hash_secret, new_key, now, random_hex,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use subtle::ConstantTimeEq;

const DAY: u64 = 24 * 60 * 60;
const WEEK: u64 = 7 * DAY;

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
            let grants = legacy_grants(std::mem::take(&mut device.models));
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
        validate_grants(&grants)?;
        let code = format!("cgs1.{encoded_url}.{}", random_hex::<24>()?);
        let expires_at = now() + DAY;
        self.update(|data| {
            let person = match data.person_id(name) {
                Ok(id) => {
                    let id = id.to_string();
                    data.active_person(&id)?;
                    id
                }
                Err(KeyError::ShareNotFound) => {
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
                person_id: invite.person,
                url: invite.url,
            })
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
        reference: &str,
        device_id: Option<&str>,
        deleted: &[String],
    ) -> Result<(), KeyError> {
        self.update(|data| {
            let person = data.person_id(reference)?.to_string();
            data.keys.retain_mut(|device| {
                if device.person.as_deref() != Some(&person)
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
            if data.people[&person].revoked
                && !data
                    .keys
                    .iter()
                    .any(|device| device.person.as_deref() == Some(&person))
            {
                data.people.remove(&person);
                data.requests.retain(|request| request.person != person);
            }
            Ok(())
        })
    }

    pub fn seen(&mut self, device: &str, grant: Option<&ShareGrant>) -> Result<(), KeyError> {
        let now = now();
        if grant.is_none()
            && self
                .data
                .keys
                .iter()
                .find(|key| key.id == device)
                .and_then(|key| key.last_seen)
                .is_some_and(|seen| now.saturating_sub(seen) < 60)
        {
            return Ok(());
        }
        self.update(|data| {
            let key = data
                .keys
                .iter_mut()
                .find(|key| key.id == device && !key.revoked)
                .ok_or(KeyError::ShareNotFound)?;
            key.last_seen = Some(now);
            if let Some(grant) = grant {
                let person = data
                    .people
                    .get_mut(key.person.as_deref().unwrap())
                    .ok_or(KeyError::ShareNotFound)?;
                for usage in &mut person.usage {
                    usage.counts.retain(|at, _| now.saturating_sub(*at) < WEEK);
                }
                person.usage.retain(|usage| !usage.counts.is_empty());
                if let Some(usage) = person
                    .usage
                    .iter_mut()
                    .find(|usage| usage.kind == grant.kind && usage.id == grant.id)
                {
                    *usage.counts.entry(now).or_default() += 1;
                } else {
                    person.usage.push(Usage {
                        kind: grant.kind,
                        id: grant.id.clone(),
                        counts: BTreeMap::from([(now, 1)]),
                    });
                }
            }
            Ok(())
        })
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
