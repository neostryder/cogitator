//! Cloudflare Access sign-in: a token is accepted only when Cloudflare's published key signed it for a trusted application
//! and its email is on the allow list. Everything else is the same as having no token. The signing keys are generated
//! fresh for each test run and never leave it.

use cogitator::access::{Access, Refusal, TOKEN_HEADER};
use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{AccessAudience, AccessConfig, Config, ConfigError, LedgerConfig};
use cogitator_core::keys::{Class, KeyStore, Scope, ShareModel};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const TEAM: &str = "example.cloudflareaccess.com";
const AUD: &str = "test-application-audience-tag";
const SECOND_AUD: &str = "second-application-audience-tag";
const KID: &str = "test-kid";

/// Cloudflare's key (the one the verifier trusts) and a stranger's key, as signing keys plus the published key set.
struct Keys {
    cloudflare: Vec<u8>,
    stranger: Vec<u8>,
    jwks: String,
}

fn keys() -> &'static Keys {
    static KEYS: OnceLock<Keys> = OnceLock::new();
    KEYS.get_or_init(|| {
        let make = || RsaPrivateKey::new(&mut rand_core06::OsRng, 2048).unwrap();
        let (cloudflare, stranger) = (make(), make());
        let b64 = |bytes: Vec<u8>| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
        let public = cloudflare.to_public_key();
        let jwks = json!({"keys": [{"kty": "RSA", "alg": "RS256", "use": "sig", "kid": KID, "n": b64(public.n().to_bytes_be()), "e": b64(public.e().to_bytes_be())}]}).to_string();
        Keys { cloudflare: cloudflare.to_pkcs1_der().unwrap().as_bytes().to_vec(), stranger: stranger.to_pkcs1_der().unwrap().as_bytes().to_vec(), jwks }
    })
}

fn config() -> AccessConfig {
    AccessConfig { team_domain: TEAM.into(), aud: AccessAudience::Multiple(vec![AUD.into(), SECOND_AUD.into()]), manage_emails: vec!["Owner@Example.com".into()] }
}

fn load_access(aud_line: &str) -> Result<AccessConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cogitator.toml");
    std::fs::write(&path, format!("data_dir = 'data'\n[access]\nteam_domain = '{TEAM}'\nmanage_emails = ['Owner@Example.com']\n{aud_line}\n")).unwrap();
    Ok(Config::load(&path)?.access.unwrap())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

struct Claims {
    aud: Option<&'static [&'static str]>,
    iss: String,
    exp: u64,
    email: Option<&'static str>,
}

impl Default for Claims {
    fn default() -> Self {
        Claims { aud: Some(&[AUD]), iss: format!("https://{TEAM}"), exp: now() + 600, email: Some("owner@example.com") }
    }
}

fn sign(claims: &Claims, der: &[u8], kid: &str, alg: Algorithm) -> String {
    let mut body = json!({"iss": claims.iss, "exp": claims.exp, "iat": now()});
    if let Some(aud) = claims.aud {
        body["aud"] = json!(aud);
    }
    if let Some(email) = claims.email {
        body["email"] = json!(email);
    }
    let mut header = Header::new(alg);
    header.kid = Some(kid.into());
    let key = match alg {
        Algorithm::RS256 => EncodingKey::from_rsa_der(der),
        _ => EncodingKey::from_secret(b"not-a-cloudflare-key"),
    };
    encode(&header, &body, &key).unwrap()
}

fn good(claims: &Claims) -> String {
    sign(claims, &keys().cloudflare, KID, Algorithm::RS256)
}

fn verifier() -> Access {
    Access::with_keys(&config(), serde_json::from_str::<JwkSet>(&keys().jwks).unwrap())
}

#[tokio::test]
async fn a_genuine_token_for_an_allowed_email_signs_in_whatever_the_case() {
    assert_eq!(verifier().verify(&good(&Claims::default())).await, Ok("owner@example.com".to_string()));
}

#[tokio::test]
async fn a_token_signed_by_someone_else_is_refused_even_with_a_known_kid() {
    let forged = sign(&Claims::default(), &keys().stranger, KID, Algorithm::RS256);
    assert_eq!(verifier().verify(&forged).await, Err(Refusal::Invalid));
}

#[tokio::test]
async fn an_expired_token_is_refused() {
    let expired = good(&Claims { exp: now() - 3600, ..Claims::default() });
    assert_eq!(verifier().verify(&expired).await, Err(Refusal::Invalid));
}

#[tokio::test]
async fn a_token_for_another_application_or_team_is_refused() {
    assert_eq!(verifier().verify(&good(&Claims { aud: Some(&["another-application"]), ..Claims::default() })).await, Err(Refusal::Invalid));
    assert_eq!(verifier().verify(&good(&Claims { iss: "https://evil.cloudflareaccess.com".into(), ..Claims::default() })).await, Err(Refusal::Invalid));
}

#[tokio::test]
async fn an_email_off_the_allow_list_or_a_service_token_is_genuine_but_not_allowed() {
    let stranger = good(&Claims { email: Some("stranger@example.com"), ..Claims::default() });
    assert_eq!(verifier().verify(&stranger).await, Err(Refusal::NotAllowed(Some("stranger@example.com".into()))));
    let service = good(&Claims { email: None, ..Claims::default() });
    assert_eq!(verifier().verify(&service).await, Err(Refusal::NotAllowed(None)));
}

#[tokio::test]
async fn algorithm_tricks_and_junk_are_refused() {
    let hmac = sign(&Claims::default(), &keys().cloudflare, KID, Algorithm::HS256);
    assert_eq!(verifier().verify(&hmac).await, Err(Refusal::Invalid));
    assert_eq!(verifier().verify("not.a.jwt").await, Err(Refusal::Invalid));
    assert_eq!(verifier().verify("").await, Err(Refusal::Invalid));
}

#[tokio::test]
async fn a_key_id_cloudflare_does_not_publish_is_refused_when_the_key_set_cannot_be_refetched() {
    let unknown = sign(&Claims::default(), &keys().cloudflare, "rotated-away", Algorithm::RS256);
    assert_eq!(verifier().verify(&unknown).await, Err(Refusal::Invalid));
}

struct Gateway {
    base: String,
    manage_key: String,
    share_key: String,
    client: reqwest::Client,
}

async fn gateway(access: Option<AccessConfig>) -> Gateway {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("cog-access-{}-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000, preempt_drain_secs: 1, cap_percent: None, warm: Vec::new() },
        engines: Vec::new(),
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: 18700,
        gate: None,
        media: None,
        sd: None,
        access: access.clone(),
        lease: Default::default(),
        sharing: Default::default(),
    };
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let manage_key = store.create("test-manage", Scope::Manage).unwrap();
    let share_key = store.create_share("guest", vec![ShareModel { id: "chat".into(), class: Class::Low }]).unwrap();
    let manager = Manager::new(&cfg);
    let mut state = gateway::app_state(manager, keys_path).unwrap().without_share_request_notifications();
    if let Some(access) = &access {
        state = state.with_access(std::sync::Arc::new(Access::with_keys(access, serde_json::from_str::<JwkSet>(&keys().jwks).unwrap())));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Gateway { base, manage_key, share_key, client: reqwest::Client::new() }
}

impl Gateway {
    async fn get(&self, path: &str, token: Option<&str>) -> reqwest::Response {
        let mut request = self.client.get(format!("{}{path}", self.base));
        if let Some(token) = token {
            request = request.header(TOKEN_HEADER, token);
        }
        request.send().await.unwrap()
    }
}

#[tokio::test]
async fn the_gateway_lets_an_allowed_person_manage_without_a_key() {
    let access = load_access(&format!("aud = [' {AUD} ', '{SECOND_AUD}', '{AUD}']")).unwrap();
    let g = gateway(Some(access)).await;
    let me = g.get("/api/v1/whoami", Some(&good(&Claims::default()))).await.json::<Value>().await.unwrap();
    assert_eq!(me, json!({"access": true, "signed_in": true, "email": "owner@example.com", "manage": true}));
    assert_eq!(g.get("/api/v1/ledger", Some(&good(&Claims::default()))).await.status(), 200);
    assert_eq!(g.get("/v1/models", Some(&good(&Claims::default()))).await.status(), 200);
    let second = good(&Claims { aud: Some(&[SECOND_AUD]), ..Claims::default() });
    assert_eq!(g.get("/v1/models", Some(&second)).await.status(), 200);
    let multiple = good(&Claims { aud: Some(&["another-application", SECOND_AUD]), ..Claims::default() });
    assert_eq!(g.get("/v1/models", Some(&multiple)).await.status(), 200);
}

#[tokio::test]
async fn a_config_with_one_audience_string_still_loads_and_verifies() {
    let access = load_access(&format!("aud = '{AUD}'")).unwrap();
    let g = gateway(Some(access)).await;
    assert_eq!(g.get("/api/v1/ledger", Some(&good(&Claims::default()))).await.status(), 200);
    let second = good(&Claims { aud: Some(&[SECOND_AUD]), ..Claims::default() });
    assert_eq!(g.get("/api/v1/ledger", Some(&second)).await.status(), 401);
}

#[test]
fn access_requires_at_least_one_tag_and_rejects_blank_tags() {
    assert!(load_access("").unwrap_err().to_string().contains("missing field `aud`"));
    assert_eq!(load_access("aud = []").unwrap_err().to_string(), "invalid config: access.aud must contain at least one audience tag");
    for line in ["aud = '  '", "aud = ['', '  ']", "aud = ['valid-tag', '  ']"] {
        assert_eq!(load_access(line).unwrap_err().to_string(), "invalid config: access.aud must not contain blank audience tags");
    }
}

#[tokio::test]
async fn the_gateway_refuses_forged_expired_foreign_and_unlisted_sign_ins() {
    let g = gateway(Some(config())).await;
    let forged = sign(&Claims::default(), &keys().stranger, KID, Algorithm::RS256);
    let expired = good(&Claims { aud: Some(&[SECOND_AUD]), exp: now() - 3600, ..Claims::default() });
    let foreign = good(&Claims { aud: Some(&["another-application"]), ..Claims::default() });
    let wrong_issuer = good(&Claims { aud: Some(&[SECOND_AUD]), iss: "https://evil.cloudflareaccess.com".into(), ..Claims::default() });
    let missing_aud = good(&Claims { aud: None, ..Claims::default() });
    let empty_aud = good(&Claims { aud: Some(&[]), ..Claims::default() });
    for token in [forged, expired, foreign, wrong_issuer, missing_aud, empty_aud] {
        let denied = g.get("/api/v1/ledger", Some(&token)).await;
        assert_eq!(denied.status(), 401);
        assert_eq!(denied.json::<Value>().await.unwrap()["error"]["code"], "invalid_access_token");
        let me = g.get("/api/v1/whoami", Some(&token)).await.json::<Value>().await.unwrap();
        assert_eq!(me["signed_in"], false);
    }
    let stranger = good(&Claims { aud: Some(&[SECOND_AUD]), email: Some("stranger@example.com"), ..Claims::default() });
    assert_eq!(g.get("/api/v1/ledger", Some(&stranger)).await.status(), 403);
    let me = g.get("/api/v1/whoami", Some(&stranger)).await.json::<Value>().await.unwrap();
    assert_eq!(me, json!({"access": true, "signed_in": true, "email": "stranger@example.com", "manage": false}));
}

#[tokio::test]
async fn without_a_token_the_old_key_rules_still_hold() {
    let g = gateway(Some(config())).await;
    assert_eq!(g.get("/api/v1/ledger", None).await.status(), 401);
    let keyed = g.client.get(format!("{}/api/v1/ledger", g.base)).bearer_auth(&g.manage_key).send().await.unwrap();
    assert_eq!(keyed.status(), 200);
    let me = g.get("/api/v1/whoami", None).await.json::<Value>().await.unwrap();
    assert_eq!(me, json!({"access": true, "signed_in": false, "manage": false}));
}

#[tokio::test]
async fn a_share_bearer_takes_precedence_over_access_headers() {
    let g = gateway(Some(config())).await;
    let get = |path: &str, token: String| {
        g.client.get(format!("{}{path}", g.base)).bearer_auth(&g.share_key)
            .header("cf-access-client-id", "example-test-client")
            .header("cf-access-client-secret", "example-test-placeholder")
            .header(TOKEN_HEADER, token)
    };
    let service = good(&Claims { email: None, ..Claims::default() });
    assert_eq!(get("/v1/models", service).send().await.unwrap().status(), 200);
    let owner = good(&Claims::default());
    let denied = get("/api/v1/ledger", owner).send().await.unwrap();
    assert_eq!(denied.status(), 403);
    assert_eq!(denied.headers()["x-cogitator-error"], "insufficient_scope");
}

#[tokio::test]
async fn a_gateway_with_no_access_config_ignores_the_header_entirely() {
    let g = gateway(None).await;
    assert_eq!(g.get("/api/v1/ledger", Some(&good(&Claims::default()))).await.status(), 401);
    let me = g.get("/api/v1/whoami", Some(&good(&Claims::default()))).await.json::<Value>().await.unwrap();
    assert_eq!(me, json!({"access": false, "signed_in": false, "manage": false}));
}

#[tokio::test]
async fn wildcard_entries_match_before_the_at_sign_only() {
    let cfg = AccessConfig { manage_emails: vec!["owner*@example.com".into(), "*@*".into(), "anyone@*.com".into()], ..config() };
    let access = Access::with_keys(&cfg, serde_json::from_str::<JwkSet>(&keys().jwks).unwrap());
    let token = |email: &'static str| good(&Claims { email: Some(email), ..Claims::default() });
    assert_eq!(access.verify(&token("owner@example.com")).await, Ok("owner@example.com".to_string()));
    assert_eq!(access.verify(&token("Owner-GitHub@Example.com")).await, Ok("owner-github@example.com".to_string()));
    assert_eq!(access.verify(&token("owner@other.com")).await, Err(Refusal::NotAllowed(Some("owner@other.com".into()))));
    assert_eq!(access.verify(&token("guest@example.com")).await, Err(Refusal::NotAllowed(Some("guest@example.com".into()))));
    assert_eq!(access.verify(&token("anyone@evil.com")).await, Err(Refusal::NotAllowed(Some("anyone@evil.com".into()))));
    assert_eq!(access.verify(&token("guest@other.com")).await, Err(Refusal::NotAllowed(Some("guest@other.com".into()))));
}
