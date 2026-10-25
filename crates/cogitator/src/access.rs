//! Cloudflare Access sign-in for people. A browser that reached the gateway through Access carries a signed token in
//! `Cf-Access-Jwt-Assertion`. The gateway checks Cloudflare's signature, the application audience, the issuer and the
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
    aud: String,
    emails: HashSet<String>,
    http: reqwest::Client,
    cache: Mutex<Cache>,
}

impl Access {
    pub fn new(cfg: &AccessConfig) -> Self {
        Access {
            team: cfg.team_domain.trim().trim_start_matches("https://").trim_end_matches('/').to_string(),
            aud: cfg.aud.trim().to_string(),
            emails: cfg.manage_emails.iter().map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()).collect(),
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
        let mut rules = Validation::new(Algorithm::RS256);
        rules.set_audience(&[self.aud.as_str()]);
        rules.set_issuer(&[format!("https://{}", self.team)]);
        rules.leeway = 30;
        let claims = decode::<Claims>(token, &key, &rules).map_err(|_| Refusal::Invalid)?.claims;
        let email = claims.email.map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty());
        match email {
            Some(e) if self.emails.contains(&e) => Ok(e),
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

    /// Whether this email may manage the machine; the cabinet uses it to say who is signed in.
    pub fn may_manage(&self, email: &str) -> bool {
        self.emails.contains(&email.to_ascii_lowercase())
    }
}
