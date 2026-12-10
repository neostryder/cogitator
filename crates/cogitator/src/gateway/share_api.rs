use super::{AppState, error, insufficient_scope, share};
use crate::cloudflare::{ServiceTokens, TokenAccess};
use crate::manager::ShareAvailability;
use crate::sharing;
use axum::body::to_bytes;
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Extension, Path, Request, State, rejection::JsonRejection,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use cogitator_core::config::{ShareConfig, split_member};
use cogitator_core::keys::{Class, GrantKind, KeyError, KeyStore, ShareGrant, valid_share_text};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BODY_LIMIT: usize = 16 * 1024;
const PER_ADDRESS: usize = 8;
const GLOBAL: usize = 64;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Settings {
    config: ShareConfig,
    tokens: Option<Arc<dyn ServiceTokens>>,
    failures: Mutex<Failures>,
}

impl Settings {
    pub(super) fn new(config: ShareConfig, tokens: Option<Arc<dyn ServiceTokens>>) -> Self {
        Self {
            config,
            tokens,
            failures: Mutex::default(),
        }
    }
}

#[derive(Default)]
struct Failures {
    all: VecDeque<(Instant, Option<IpAddr>)>,
}

impl Failures {
    fn allow(&mut self, ip: Option<IpAddr>, now: Instant) -> bool {
        while self
            .all
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW)
        {
            self.all.pop_front();
        }
        self.all.len() < GLOBAL
            && self.all.iter().filter(|(_, failed)| *failed == ip).count() < PER_ADDRESS
    }

    fn record(&mut self, ip: Option<IpAddr>, now: Instant) {
        self.all.push_back((now, ip));
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(share::ME, get(me).delete(leave))
        .route(share::REQUESTS, get(my_requests).post(request_access))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

pub(super) fn manage_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/shares", get(people))
        .route("/api/v1/shares/invites", post(invite))
        .route("/api/v1/shares/{person}/grants", put(grants))
        .route(
            "/api/v1/shares/{person}/devices/{device}",
            delete(delete_device),
        )
        .route("/api/v1/shares/{person}", delete(delete_person))
        .route("/api/v1/shares/requests", get(requests))
        .route("/api/v1/shares/requests/{id}/approve", post(approve))
        .route("/api/v1/shares/requests/{id}/deny", post(deny))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

fn share_error(key: KeyError) -> Response {
    match key {
        KeyError::ShareNotFound => error(StatusCode::NOT_FOUND, "share_not_found", "no such share"),
        KeyError::RequestNotFound => error(
            StatusCode::NOT_FOUND,
            "request_not_found",
            "no such pending request",
        ),
        KeyError::TooManyRequests => error(
            StatusCode::CONFLICT,
            "too_many_requests",
            "five requests are already pending",
        ),
        KeyError::AlreadyGranted => error(
            StatusCode::CONFLICT,
            "already_granted",
            "that grant is already shared",
        ),
        KeyError::ExistingPersonGrants => error(
            StatusCode::BAD_REQUEST,
            "existing_person_grants",
            "omit grants when inviting an existing person",
        ),
        KeyError::AmbiguousShare
        | KeyError::EmptyShare
        | KeyError::InvalidShareInput
        | KeyError::InvalidShareModel
        | KeyError::InvalidShareClass
        | KeyError::GrantRequired => error(
            StatusCode::BAD_REQUEST,
            "invalid_share_input",
            &key.to_string(),
        ),
        _ => unavailable(),
    }
}

fn unavailable() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "share_unavailable",
        "sharing is unavailable",
    )
}

fn invalid_input() -> Response {
    share_error(KeyError::InvalidShareInput)
}

fn invalid_invite() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "invalid_invite",
        "invalid or expired invite",
    )
}

fn no_store(json: impl Serialize) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json),
    )
        .into_response()
}

fn store(state: &AppState) -> Result<KeyStore, KeyError> {
    KeyStore::open(&state.keys.lock().unwrap().path)
}

#[derive(Deserialize)]
struct InviteBody {
    person: String,
    #[serde(default)]
    grants: Vec<ShareGrant>,
}

async fn invite(
    State(state): State<AppState>,
    body: Result<Json<InviteBody>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return invalid_input();
    };
    let result = store(&state).and_then(|mut store| {
        sharing::issue_invite(
            &mut store,
            state.sharing.config.public_base_url.as_deref(),
            &body.person,
            body.grants,
        )
    });
    match result {
        Ok(invite) => no_store(invite),
        Err(err) => share_error(err),
    }
}

#[derive(Deserialize)]
struct RedeemBody {
    code: String,
    device: String,
}

#[derive(Serialize)]
struct Redeemed {
    cogitator_share: u8,
    url: String,
    person: String,
    device: String,
    key: String,
    access: Option<TokenAccess>,
    grants: Vec<ShareGrant>,
}

fn redeem_client_ip(peer: Option<IpAddr>, trust_proxy: bool, headers: &HeaderMap) -> Option<IpAddr> {
    let peer = peer.map(|ip| ip.to_canonical());
    if trust_proxy && peer.is_some_and(|ip| ip.is_loopback()) {
        headers
            .get("cf-connecting-ip")
            .and_then(|ip| ip.to_str().ok())
            .and_then(|ip| ip.parse::<IpAddr>().ok())
            .map(|ip| ip.to_canonical())
            .or(peer)
    } else {
        peer
    }
}

#[test]
fn redemption_trusts_configured_loopback_proxies_in_both_address_forms() {
    let mut headers = HeaderMap::new();
    headers.insert("cf-connecting-ip", HeaderValue::from_static("::ffff:192.0.2.42"));
    let client = "192.0.2.42".parse().ok();
    let loopback = "127.0.0.1".parse().ok();
    let remote = "192.0.2.10".parse().ok();
    assert_eq!(redeem_client_ip(loopback, true, &headers), client);
    assert_eq!(redeem_client_ip("::ffff:127.0.0.1".parse().ok(), true, &headers), client);
    assert_eq!(redeem_client_ip(loopback, false, &headers), loopback);
    assert_eq!(redeem_client_ip(remote, true, &headers), remote);
    assert_eq!(redeem_client_ip(None, true, &headers), None);
    headers.insert("cf-connecting-ip", HeaderValue::from_static("invalid"));
    assert_eq!(redeem_client_ip(loopback, true, &headers), loopback);
}

pub(super) async fn redeem(State(state): State<AppState>, req: Request) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|addr| addr.ip());
    let ip = redeem_client_ip(peer, state.sharing.config.trust_cloudflare_connecting_ip, req.headers());
    let body = tokio::time::timeout(
        Duration::from_secs(5),
        to_bytes(req.into_body(), BODY_LIMIT),
    )
    .await;
    let body: Option<RedeemBody> = body
        .ok()
        .and_then(Result::ok)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let claim = {
        let mut failures = state.sharing.failures.lock().unwrap();
        let now = Instant::now();
        if !failures.allow(ip, now) {
            return (
                [(header::RETRY_AFTER, "60")],
                error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "redeem_limited",
                    "too many attempts",
                ),
            )
                .into_response();
        }
        let claim = body
            .filter(|body| {
                valid_share_text(&body.device, 128)
                    && body.code.len() <= 2048
                    && !body.device.contains(&body.code)
            })
            .ok_or(KeyError::InvalidInvite)
            .and_then(|body| {
                let mut store = store(&state)?;
                let claim = store.claim_invite(&body.code)?;
                Ok((store, claim, body.device))
            });
        if matches!(claim, Err(KeyError::InvalidInvite)) {
            failures.record(ip, now);
        }
        claim
    };
    let (mut store, claim, device) = match claim {
        Ok(claim) => claim,
        Err(KeyError::InvalidInvite) => return invalid_invite(),
        Err(err) => return share_error(err),
    };
    // Once claimed, finish minting and saving the device even if the HTTP caller disconnects.
    let task = tokio::spawn(async move {
        let tokens = state.sharing.tokens.as_deref();
        let token = async {
            if let Some(client) = tokens {
                let mut nonce = [0; 12];
                getrandom::fill(&mut nonce).map_err(|_| ())?;
                let label = format!("Cogitator share {}", hex::encode(nonce));
                return client.create(&label).await.map(Some).map_err(|_| ());
            }
            Ok(None)
        }
        .await;
        let token = match token {
            Ok(token) => token,
            Err(()) => {
                restore_invite(&mut store, claim);
                return Err(unavailable());
            }
        };
        let token_id = token.as_ref().map(|token| token.id.clone());
        let key = match store.add_device(&claim.person_id, &device, token_id) {
            Ok(key) => key,
            Err(_) => {
                if let (Some(client), Some(token)) = (tokens, token)
                    && client.delete(&token.id).await.is_err()
                {
                    tracing::error!(token_id = %token.id, "could not clean up an unpaired Cloudflare service token");
                    return Err(error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "share_unavailable",
                        "device setup failed and the owner must issue a new invite",
                    ));
                }
                restore_invite(&mut store, claim);
                return Err(unavailable());
            }
        };
        let person = store.person(&claim.person_id).ok_or_else(unavailable)?;
        Ok(Redeemed {
            cogitator_share: 2,
            url: claim.url,
            person: person.name.clone(),
            device,
            key,
            access: token.map(|token| token.access),
            grants: person.grants(|id| state.manager.is_role(id)),
        })
    });
    match task.await {
        Ok(Ok(redeemed)) => no_store(redeemed),
        Ok(Err(response)) => response,
        Err(_) => unavailable(),
    }
}

fn restore_invite(store: &mut KeyStore, claim: cogitator_core::keys::ClaimedInvite) {
    if store.restore_invite(claim).is_err() {
        tracing::warn!("could not restore a share invite");
    }
}

fn grantable(state: &AppState) -> (Vec<String>, Vec<String>) {
    let roles = state
        .manager
        .role_names()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let peers = state.fleet.peer_models();
    let mut models = state.manager.model_ids();
    models.extend(
        peers
            .iter()
            .filter_map(|model| model["id"].as_str().map(String::from)),
    );
    models.extend(
        state
            .manager
            .sd_config()
            .into_iter()
            .flat_map(|sd| sd.models.iter().map(|model| model.name.clone())),
    );
    models.sort();
    models.dedup();
    (roles, models)
}

async fn people(State(state): State<AppState>) -> Response {
    let (roles, models) = grantable(&state);
    let mut keys = state.keys.lock().unwrap();
    keys.refresh();
    Json(
        json!({"shares": sharing::people(&keys.store, |id| state.manager.is_role(id)),
        "grantable": {"roles": roles, "models": models}}),
    )
    .into_response()
}

#[derive(Deserialize)]
struct GrantsBody {
    grants: Vec<ShareGrant>,
}

async fn grants(
    State(state): State<AppState>,
    Path(person): Path<String>,
    body: Result<Json<GrantsBody>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return invalid_input();
    };
    match store(&state).and_then(|mut store| store.set_grants(&person, body.grants, false)) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => share_error(err),
    }
}

async fn revoke(state: AppState, person: String, device: Option<String>) -> Response {
    let path = state.keys.lock().unwrap().path.clone();
    let task = tokio::spawn(async move {
        sharing::revoke(
            &path,
            state.sharing.tokens.as_deref(),
            &person,
            device.as_deref(),
        )
        .await
    });
    match task.await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(err)) => match err.downcast::<KeyError>() {
            Ok(err) => share_error(err),
            Err(_) => error(
                StatusCode::SERVICE_UNAVAILABLE,
                "token_delete_failed",
                "could not delete the service token",
            ),
        },
        Err(_) => unavailable(),
    }
}

async fn delete_person(State(state): State<AppState>, Path(person): Path<String>) -> Response {
    revoke(state, person, None).await
}

async fn delete_device(
    State(state): State<AppState>,
    Path((person, device)): Path<(String, String)>,
) -> Response {
    revoke(state, person, Some(device)).await
}

async fn leave(
    State(state): State<AppState>,
    identity: Option<Extension<share::Grant>>,
) -> Response {
    let Some(Extension(identity)) = identity else {
        return insufficient_scope();
    };
    revoke(state, identity.person_id, Some(identity.device_id)).await
}

async fn me(State(state): State<AppState>, identity: Option<Extension<share::Grant>>) -> Response {
    let Some(Extension(identity)) = identity else {
        return insufficient_scope();
    };
    let status: Vec<_> = identity
        .grants
        .iter()
        .map(|grant| grant_status(&state, grant))
        .collect();
    Json(json!({"person": identity.person, "device": identity.device, "grants": identity.grants, "status": status})).into_response()
}

fn grant_status(state: &AppState, grant: &ShareGrant) -> serde_json::Value {
    use ShareAvailability::*;
    let mut chain = share::candidates(state, grant);
    if chain.is_empty()
        && grant.kind == GrantKind::Model
        && let Some(model) = state.manager.sd_config().and_then(|sd| sd.model(&grant.id))
    {
        chain.push(model.engine_id());
    }
    let primary = chain
        .first()
        .map(|id| split_member(id).0)
        .unwrap_or("")
        .to_string();
    let mut members: HashMap<_, _> = chain
        .iter()
        .enumerate()
        .map(|(index, id)| (id.clone(), index))
        .collect();
    if grant.kind == GrantKind::Role && state.manager.is_spread(&grant.id) {
        state.manager.order_by_load(&mut chain);
    }
    let mut best = (Unavailable, 0);
    for member in chain {
        let (name, peer) = split_member(&member);
        if grant.kind == GrantKind::Role
            && name != primary
            && state.fleet.refuses_degrade(&grant.id)
        {
            break;
        }
        let status = if let Some(peer) = peer {
            state
                .fleet
                .peer(peer)
                .map_or(Unavailable, |peer| peer.share_availability(name))
        } else {
            state.manager.share_availability(name, grant.class)
        };
        let index = members.remove(&member).unwrap_or(0);
        match status {
            Ready | Loading | Working => {
                best = (status, index);
                break;
            }
            Busy if best.0 == Unavailable => best = (status, index),
            _ => {}
        }
    }
    let (status, index) = best;
    let status = if status == Working { Busy } else { status };
    let detail = match status {
        Ready => "can serve requests",
        Loading => "starting",
        Busy | Working => "temporarily busy",
        Unavailable => "no model available",
    };
    json!({"id": grant.id, "kind": grant.kind, "state": status,
        "serving": if index == 0 { "primary" } else { "backup" }, "detail": detail})
}

#[derive(Deserialize)]
struct WantBody {
    want: String,
    note: Option<String>,
}

async fn request_access(
    State(state): State<AppState>,
    identity: Option<Extension<share::Grant>>,
    body: Result<Json<WantBody>, JsonRejection>,
) -> Response {
    let Some(Extension(identity)) = identity else {
        return insufficient_scope();
    };
    let Ok(Json(body)) = body else {
        return invalid_input();
    };
    let (roles, models) = grantable(&state);
    let typed = |id: &str, kind| ShareGrant {
        id: id.to_string(),
        kind,
        class: Class::Low,
    };
    let grant = match body.want.as_str() {
        want if want.starts_with("model:") && models.iter().any(|id| id == &want[6..]) => {
            Some(typed(&want[6..], GrantKind::Model))
        }
        want if want.starts_with("role:") && roles.iter().any(|id| id == &want[5..]) => {
            Some(typed(&want[5..], GrantKind::Role))
        }
        want if roles.iter().any(|id| id == want) => Some(typed(want, GrantKind::Role)),
        want if models.iter().any(|id| id == want) => Some(typed(want, GrantKind::Model)),
        _ => None,
    };
    match store(&state).and_then(|mut store| {
        store.request(
            &identity.person_id,
            &identity.device_id,
            body.want,
            body.note,
            grant,
            |id| state.manager.is_role(id),
        )
    }) {
        Ok(request) => {
            if state.share_request_notifications {
                crate::notify::share_request(
                    state.sharing.config.on_share_request.as_deref(),
                    &identity.person,
                    &request.want,
                );
            }
            (StatusCode::CREATED, Json(request)).into_response()
        }
        Err(err) => share_error(err),
    }
}

async fn my_requests(
    State(state): State<AppState>,
    identity: Option<Extension<share::Grant>>,
) -> Response {
    let Some(Extension(identity)) = identity else {
        return insufficient_scope();
    };
    let mut keys = state.keys.lock().unwrap();
    keys.refresh();
    Json(json!({"requests": keys.store.requests(Some(&identity.person_id)).map(|(_, req)| req).collect::<Vec<_>>()})).into_response()
}

async fn requests(State(state): State<AppState>) -> Response {
    let mut keys = state.keys.lock().unwrap();
    keys.refresh();
    Json(json!({"requests": sharing::requests(&keys.store)})).into_response()
}

#[derive(Deserialize)]
struct ApproveBody {
    class: Option<Class>,
    grant: Option<ShareGrant>,
}

#[derive(Deserialize)]
struct DenyBody {
    note: Option<String>,
}

async fn approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ApproveBody>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return invalid_input();
    };
    decide(
        &state,
        &id,
        Some((body.class.unwrap_or(Class::Low), body.grant)),
        None,
    )
}

async fn deny(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<DenyBody>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return invalid_input();
    };
    decide(&state, &id, None, body.note)
}

fn decide(
    state: &AppState,
    id: &str,
    approval: Option<(Class, Option<ShareGrant>)>,
    note: Option<String>,
) -> Response {
    let result = store(state).and_then(|mut store| {
        let request = store.decide(id, approval, note, |id| state.manager.is_role(id))?;
        let person = store
            .requests(None)
            .find(|(_, entry)| entry.id == id)
            .map_or("", |(person, _)| person);
        Ok(sharing::request_for_owner(&store, person, &request))
    });
    match result {
        Ok(request) => Json(request).into_response(),
        Err(err) => share_error(err),
    }
}
