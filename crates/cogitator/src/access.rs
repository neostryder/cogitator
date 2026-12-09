//! Cloudflare Access sign-in for people. A browser that reached the gateway through Access carries a signed token in
//! `Cf-Access-Jwt-Assertion`. The gateway checks Cloudflare's signature, the configured audiences, the issuer, and the
//! expiry, and then looks the email up in the allow list. The header alone proves nothing: a request that reaches the
//! gateway some other way can send any header it likes, so a token that fails the signature check is the same as no token.

use cogitator_core::config::AccessConfig;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// The header Cloudflare adds to every request that passed an Access policy.
pub const TOKEN_HEADER: &str = "cf-access-jwt-assertion";

/// How long Cloudflare's published keys are trusted before they are fetched again.
const KEYS_TTL: Duration = Duration::from_secs(3600);
/// A token signed by a key we do not know triggers a refetch, but never more often than this.
const REFETCH_FLOOR: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct Claims {
    #[serde(default)]
    email: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No token, a token that is not a JWT, or one signed with a key Cloudflare does not publish.
    Invalid,
    /// The token is genuine but carries no email (a service token), or its email is not on the allow list.
    NotAllowed(Option<String>),
    /// Cloudflare's keys could not be fetched, so nothing can be verified right now.
    KeysUnavailable,
}

struct Cache {
    set: Option<JwkSet>,
    fetched: Option<Instant>,
}

pub struct Access {
    team: String,
    rules: Validation,
    emails: HashSet<String>,
    /// Allow-list entries with a `*` in the part before the `@` (`owner*@example.com`), as (local pattern, domain).
    patterns: Vec<(String, String)>,
    http: reqwest::Client,
    cache: Mutex<Cache>,
}

impl Access {
    pub fn new(cfg: &AccessConfig) -> Self {
        let mut emails = HashSet::new();
        let mut patterns = Vec::new();
        for entry in cfg.manage_emails.iter().map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()) {
            match entry.split_once('@') {
                Some((local, domain)) if local.contains('*') && !domain.contains('*') && !domain.is_empty() => patterns.push((local.to_string(), domain.to_string())),
                _ if entry.contains('*') => tracing::warn!(entry = %entry, "ignoring an allow-list entry: a wildcard may only stand before the @ and the domain must be spelled out"),
                _ => {
                    emails.insert(entry);
                }
            }
        }
        let team = cfg.team_domain.trim().trim_start_matches("https://").trim_end_matches('/').to_string();
        let audiences: Vec<_> = cfg.aud.tags().iter().map(|tag| tag.trim()).filter(|tag| !tag.is_empty()).collect();
        let mut rules = Validation::new(Algorithm::RS256);
        rules.set_audience(&audiences);
        rules.set_required_spec_claims(&["exp", "aud", "iss"]);
        rules.set_issuer(&[format!("https://{team}")]);
        rules.leeway = 30;
        Access {
            team,
            rules,
            emails,
            patterns,
            http: reqwest::Client::builder().timeout(FETCH_TIMEOUT).build().expect("http client"),
            cache: Mutex::new(Cache { set: None, fetched: None }),
        }
    }

    /// Starts with Cloudflare's keys already loaded and never fetches; for tests.
    pub fn with_keys(cfg: &AccessConfig, set: JwkSet) -> Self {
        let access = Access::new(cfg);
        *access.cache.try_lock().expect("fresh cache") = Cache { set: Some(set), fetched: Some(Instant::now()) };
        access
    }

    /// The email behind a token that passed every check, or why it did not.
    pub async fn verify(&self, token: &str) -> Result<String, Refusal> {
        let header = decode_header(token).map_err(|_| Refusal::Invalid)?;
        if header.alg != Algorithm::RS256 {
            return Err(Refusal::Invalid);
        }
        let kid = header.kid.ok_or(Refusal::Invalid)?;
        let key = self.key_for(&kid).await?;
        let claims = decode::<Claims>(token, &key, &self.rules).map_err(|_| Refusal::Invalid)?.claims;
        let email = claims.email.map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty());
        match email {
            Some(e) if self.allows(&e) => Ok(e),
            other => Err(Refusal::NotAllowed(other)),
        }
    }

    async fn key_for(&self, kid: &str) -> Result<DecodingKey, Refusal> {
        let mut cache = self.cache.lock().await;
        let stale = cache.fetched.is_none_or(|t| t.elapsed() > KEYS_TTL);
        let known = cache.set.as_ref().is_some_and(|s| s.find(kid).is_some());
        let may_refetch = cache.fetched.is_none_or(|t| t.elapsed() > REFETCH_FLOOR);
        if (stale || !known) && may_refetch {
            match self.fetch().await {
                Some(set) => *cache = Cache { set: Some(set), fetched: Some(Instant::now()) },
                None => {
                    cache.fetched = Some(Instant::now());
                    if cache.set.is_none() {
                        return Err(Refusal::KeysUnavailable);
                    }
                }
            }
        }
        let jwk = cache.set.as_ref().and_then(|s| s.find(kid)).ok_or(Refusal::Invalid)?;
        DecodingKey::from_jwk(jwk).map_err(|_| Refusal::Invalid)
    }

    async fn fetch(&self) -> Option<JwkSet> {
        let url = format!("https://{}/cdn-cgi/access/certs", self.team);
        let body = self.http.get(url).send().await.ok()?.error_for_status().ok()?.text().await.ok()?;
        serde_json::from_str::<JwkSet>(&body).ok()
    }

    /// Whether this email may manage the machine, by exact entry or by a wildcard entry.
    pub fn allows(&self, email: &str) -> bool {
        let email = email.to_ascii_lowercase();
        if self.emails.contains(&email) {
            return true;
        }
        let Some((local, domain)) = email.split_once('@') else { return false };
        self.patterns.iter().any(|(pattern, d)| d == domain && glob(pattern, local))
    }
}

/// Matches `text` against a pattern where `*` stands for any run of characters, including none.
fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if parts.len() == 1 {
        return pattern == text;
    }
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::glob;

    #[test]
    fn wildcards_match_any_run_including_none() {
        assert!(glob("owner*", "owner"));
        assert!(glob("owner*", "owner-github"));
        assert!(glob("o*n*b", "owner-b"));
        assert!(!glob("owner*", "xowner"));
        assert!(!glob("o*n*b", "ob"));
        assert!(!glob("owner*b", "owner"));
        assert!(glob("exact", "exact"));
        assert!(!glob("exact", "exactly"));
    }
}
