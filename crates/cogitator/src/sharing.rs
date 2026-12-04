use crate::cloudflare::{Cloudflare, ServiceTokens, TokenError};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use cogitator_core::config::ShareConfig;
use cogitator_core::keys::{IssuedInvite, KeyError, KeyStore};
use cogitator_core::keys::{ShareGrant, ShareRequest};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub fn token_client(config: &ShareConfig) -> Result<Option<Arc<dyn ServiceTokens>>, TokenError> {
    config
        .cloudflare
        .as_ref()
        .map(|config| {
            Cloudflare::new(config).map(|client| Arc::new(client) as Arc<dyn ServiceTokens>)
        })
        .transpose()
}

pub fn issue_invite(
    store: &mut KeyStore,
    url: Option<&str>,
    person: &str,
    grants: Vec<ShareGrant>,
) -> Result<IssuedInvite, KeyError> {
    let url = url
        .filter(|text| !text.contains('@'))
        .and_then(|text| reqwest::Url::parse(text).ok())
        .filter(|url| {
            matches!(url.scheme(), "https" | "http")
                && url.host().is_some()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .ok_or(KeyError::InvalidShareInput)?;
    let url = url.as_str().trim_end_matches('/');
    if url.len() > 1024 {
        return Err(KeyError::InvalidShareInput);
    }
    store.issue_invite(
        person,
        grants,
        url.to_string(),
        &URL_SAFE_NO_PAD.encode(url),
    )
}

pub async fn revoke(
    path: &Path,
    client: Option<&dyn ServiceTokens>,
    person: &str,
    device: Option<&str>,
) -> anyhow::Result<()> {
    let mut store = KeyStore::open(path)?;
    let person = store.share_id(person)?.to_string();
    let tokens = store.revoke_share(&person, device)?;
    let mut deleted = Vec::new();
    for token in &tokens {
        if let Some(client) = client
            && client.delete(token).await.is_ok()
        {
            deleted.push(token.clone());
        }
    }
    store.finish_revocation(&person, device, &deleted)?;
    if deleted.len() != tokens.len() {
        return Err(TokenError.into());
    }
    Ok(())
}

pub fn people(store: &KeyStore, is_role: impl Fn(&str) -> bool) -> Vec<Value> {
    store.people().map(|(id, person)| {
        let devices = store.devices(id).map(|key| json!({
            "id": key.id, "name": key.name, "created": key.created,
            "last_seen": key.last_seen, "revoked": key.revoked,
        })).collect::<Vec<_>>();
        let grants = person.grants(&is_role);
        let usage = grants.iter().map(|grant| {
            let [day, week] = person.usage(grant);
            json!({"id": grant.id, "kind": grant.kind, "last_24h": day, "last_7d": week})
        }).collect::<Vec<_>>();
        json!({"id": id, "name": person.name, "devices": devices, "grants": grants, "usage": usage})
    }).collect()
}

pub fn requests(store: &KeyStore) -> Vec<Value> {
    store
        .requests(None)
        .map(|(person, request)| request_for_owner(store, person, request))
        .collect()
}

pub fn request_for_owner(store: &KeyStore, person: &str, request: &ShareRequest) -> Value {
    let mut value = json!(request);
    value["person_id"] = json!(person);
    value["person"] = json!(store.person(person).map(|person| &person.name));
    value
}
