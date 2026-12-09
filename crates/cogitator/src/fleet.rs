//! The other Cogitators this one can hand work to: who is up, what they serve, and how to forward a request.
//!
//! A role chain may name a model on a peer as `model@peer`. The gateway tries the chain in order; a peer that
//! is down, refuses the key or cannot take the work is skipped, so a client keeps one address when a machine drops.

use axum::body::Bytes;
use axum::http::{HeaderValue, Method, header};
use cogitator_core::config::{Config, Degrade, PeerConfig};
use cogitator_core::keys::Class;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Set on a request one Cogitator forwards to another. The receiver serves it from its own models only, so two
/// machines whose chains name each other can never pass a request back and forth.
pub const VIA_HEADER: &str = "x-cogitator-via";
pub(crate) const PRIVATE_HEADER: &str = "x-cogitator-share-private";

/// The peer honors interactive work only when its configured key already permits that class; any key may lower its class.
pub const CLASS_HEADER: &str = "x-cogitator-class";

pub(crate) fn app_headers(headers: &axum::http::HeaderMap) -> axum::http::HeaderMap {
    let mut forwarded = headers.clone();
    for value in headers.get_all(header::CONNECTION) {
        if let Ok(value) = value.to_str() {
            for name in value.split(',').map(str::trim).filter(|name| !name.is_empty()) {
                forwarded.remove(name);
            }
        }
    }
    for name in ["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade", "authorization", "host", "content-length"] {
        forwarded.remove(name);
    }
    forwarded
}

const POLL_EVERY: Duration = Duration::from_secs(5);
const POLL_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct PeerState {
    /// Optimistic until the first poll says otherwise; a failed forward flips it at once.
    down: bool,
    error: Option<String>,
    models: Vec<Value>,
    ledger: Option<Value>,
    checked: Option<Instant>,
    capabilities: Option<Value>,
    capabilities_generation: u64,
    capabilities_failed: Option<Instant>,
}

pub struct Peer {
    pub name: String,
    /// Every address the peer answers on, in order of preference. Never empty.
    urls: Vec<String>,
    /// Index in `urls` of the address that answered at the latest poll.
    active: AtomicUsize,
    key: Option<String>,
    state: Mutex<PeerState>,
    /// Counts the times this peer was marked down, so a request in flight to it can stop waiting the moment it is.
    down_epoch: watch::Sender<u64>,
}

impl Peer {
    /// The address requests go to now: the first one in the list that answered at the latest poll.
    pub fn url(&self) -> &str {
        &self.urls[self.active.load(Ordering::Relaxed).min(self.urls.len() - 1)]
    }

    pub fn is_up(&self) -> bool {
        !self.state.lock().unwrap().down
    }

    pub(crate) fn share_availability(&self, id: &str) -> crate::manager::ShareAvailability {
        use crate::manager::ShareAvailability::*;
        let state = self.state.lock().unwrap();
        if state.down {
            return Unavailable;
        }
        let Some(model) = state.models.iter().find(|model| model["id"] == id) else {
            return Unavailable;
        };
        let ledger_model = state.ledger.as_ref().and_then(|ledger| ledger["models"].as_array())
            .and_then(|models| models.iter().find(|model| model["id"] == id));
        if ledger_model.is_some_and(|model| model["draining"] == true || model["yielded"].is_array()) {
            return Busy;
        }
        match model["state"].as_str() {
            Some("busy") => Working,
            Some("loading") => Loading,
            _ => Ready,
        }
    }

    pub(crate) fn capabilities(&self) -> Option<Value> {
        self.state.lock().unwrap().capabilities.clone()
    }

    pub(crate) fn spread_capabilities(&self) -> (Option<Value>, u64, bool) {
        let s = self.state.lock().unwrap();
        (s.capabilities.clone(), s.capabilities_generation, s.checked.is_none() || s.capabilities_failed.is_some_and(|t| t.elapsed() < POLL_EVERY))
    }

    /// Fires each time the peer is marked down. A request in flight to a machine that vanished (power cut, cable pulled) gets
    /// no reset from the network and would otherwise wait on it for minutes; this lets it give up at the next poll instead.
    pub fn watch_down(&self) -> watch::Receiver<u64> {
        self.down_epoch.subscribe()
    }

    fn announce_down(&self) {
        self.down_epoch.send_modify(|n| *n += 1);
    }
}

/// Why a forwarded request did not come back.
#[derive(Debug)]
pub enum ForwardError {
    /// The peer refused, reset, or timed out the connection.
    Net(reqwest::Error),
    /// The peer was marked down while the request waited on it.
    PeerDown,
}

impl std::fmt::Display for ForwardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ForwardError::Net(e) => write!(f, "{e}"),
            ForwardError::PeerDown => write!(f, "the peer went down while this request waited on it"),
        }
    }
}

pub struct Fleet {
    name: String,
    http: reqwest::Client,
    peers: Vec<Arc<Peer>>,
    refuse: HashSet<String>,
}

pub(crate) struct PeerReadFailure {
    pub reason: String,
    pub denied: bool,
}

impl Fleet {
    /// A machine with no peers.
    pub fn solo(name: &str) -> Self {
        Self { name: name.to_string(), http: client(), peers: Vec::new(), refuse: HashSet::new() }
    }

    pub fn from_config(cfg: &Config) -> Result<Self, String> {
        let name = cfg
            .name
            .clone()
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .or_else(|| std::env::var("HOSTNAME").ok())
            .unwrap_or_else(|| "cogitator".into());
        let mut peers = Vec::new();
        for p in &cfg.peers {
            peers.push(Self::configured_peer(p).map_err(|why| format!("peer {}: {why}", p.name))?);
        }
        let refuse = cfg.roles.iter().filter(|r| r.degrade == Degrade::Refuse).map(|r| r.name.clone()).collect();
        Ok(Self { name, http: client(), peers, refuse })
    }

    pub(crate) fn configured_peer(p: &PeerConfig) -> Result<Arc<Peer>, String> {
        let key = match (&p.key, &p.key_file) {
            (Some(k), _) => Some(k.trim().to_string()),
            (None, Some(f)) => Some(std::fs::read_to_string(f).map_err(|_| "cannot read key_file".to_string())?.trim().to_string()),
            (None, None) => None,
        };
        Ok(Arc::new(Peer {
            name: p.name.clone(),
            urls: p.addresses(),
            active: AtomicUsize::new(0),
            key,
            state: Mutex::new(PeerState::default()),
            down_epoch: watch::channel(0).0,
        }))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn peer(&self, name: &str) -> Option<&Arc<Peer>> {
        self.peers.iter().find(|p| p.name == name)
    }

    /// True when a role forbids answering from anything but its first model.
    pub fn refuses_degrade(&self, role: &str) -> bool {
        self.refuse.contains(role)
    }

    pub fn mark_down(&self, peer: &Peer, why: &str) {
        let mut s = peer.state.lock().unwrap();
        s.down = true;
        s.error = Some(why.to_string());
        drop(s);
        peer.announce_down();
    }

    /// Checks every peer now and again every few seconds. Does nothing when there are no peers.
    pub fn spawn_poller(self: &Arc<Self>) {
        if self.peers.is_empty() {
            return;
        }
        let fleet = self.clone();
        tokio::spawn(async move {
            loop {
                futures_util::future::join_all(fleet.peers.iter().map(|p| fleet.poll(p))).await;
                tokio::time::sleep(POLL_EVERY).await;
            }
        });
    }

    fn get(&self, peer: &Peer, base: &str, path: &str) -> reqwest::RequestBuilder {
        let mut req = self.http.get(format!("{base}{path}")).header(VIA_HEADER, &self.name).timeout(POLL_TIMEOUT);
        if let Some(k) = &peer.key {
            req = req.bearer_auth(k);
        }
        req
    }

    pub(crate) async fn read_preferred<T: DeserializeOwned>(&self, peer: &Peer, path: &str) -> Result<(usize, T), PeerReadFailure> {
        // Preferred addresses are retried first, and failures report the first address's reason.
        let mut first_failure = None;
        let mut denied = false;
        for (i, base) in peer.urls.iter().enumerate() {
            let why = match self.get(peer, base, path).send().await {
                Ok(r) if r.status().is_success() => match r.json::<T>().await {
                    Ok(doc) => return Ok((i, doc)),
                    Err(_) => "unreadable JSON answer".to_string(),
                },
                Ok(r) if r.status() == 401 || r.status() == 403 => {
                    denied = true;
                    "the peer rejected this host's key or its scope".to_string()
                }
                Ok(r) => format!("the peer answered {}", r.status().as_u16()),
                Err(e) => {
                    if e.is_timeout() {
                        "no answer".to_string()
                    } else {
                        "cannot connect".to_string()
                    }
                }
            };
            first_failure.get_or_insert(why);
        }
        Err(PeerReadFailure { reason: first_failure.unwrap_or_else(|| "cannot connect".to_string()), denied })
    }

    pub async fn poll(&self, peer: &Peer) {
        let found = self.read_preferred::<Value>(peer, "/v1/models").await;
        let mut base = peer.url().to_string();
        let result = match found {
            Ok((i, doc)) => {
                if peer.active.swap(i, Ordering::Relaxed) != i {
                    tracing::info!(peer = %peer.name, address = %peer.urls[i], "peer address changed");
                }
                base = peer.urls[i].clone();
                // Older peers include forwarded models, whose names cannot be nested in another peer reference.
                Ok(doc["data"].as_array().cloned().unwrap_or_default().into_iter().filter(|m| !m["id"].as_str().is_some_and(|id| id.contains('@'))).collect())
            }
            Err(failure) => Err(failure.reason),
        };
        // The ledger needs a manage key; without one the peer is still usable, only its memory is not shown.
        let ledger = match &result {
            Ok(_) => match self.get(peer, &base, "/api/v1/ledger").send().await {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                _ => None,
            },
            Err(_) => None,
        };
        let capabilities = match &result {
            Ok(_) => match self.get(peer, &base, "/v1/cogitator/capabilities").send().await {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                _ => None,
            },
            Err(_) => None,
        };
        let mut s = peer.state.lock().unwrap();
        if let Some(capabilities) = capabilities {
            s.capabilities = Some(capabilities);
            s.capabilities_generation += 1;
            s.capabilities_failed = None;
        } else {
            s.capabilities_failed = Some(Instant::now());
        }
        let was_down = s.down;
        s.checked = Some(Instant::now());
        match result {
            Ok(models) => {
                s.down = false;
                s.error = None;
                s.models = models;
                s.ledger = ledger;
                if was_down {
                    tracing::info!(peer = %peer.name, "peer is back");
                }
            }
            Err(why) => {
                if !was_down {
                    tracing::warn!(peer = %peer.name, %why, "peer is down");
                }
                s.down = true;
                s.error = Some(why);
                s.models.clear();
                s.ledger = None;
                peer.announce_down();
            }
        }
    }

    /// Sends a request on to a peer, asking for `model` by the name the peer knows it by.
    pub async fn forward(
        &self,
        peer: &Peer,
        method: Method,
        path: &str,
        content_type: Option<&HeaderValue>,
        body: Bytes,
        class: Class,
    ) -> Result<reqwest::Response, ForwardError> {
        self.forward_stamped(peer, method, path, content_type, body, class, &axum::http::HeaderMap::new()).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn forward_stamped(
        &self,
        peer: &Peer,
        method: Method,
        path: &str,
        content_type: Option<&HeaderValue>,
        body: Bytes,
        class: Class,
        headers: &axum::http::HeaderMap,
    ) -> Result<reqwest::Response, ForwardError> {
        let mut gone = peer.watch_down();
        // Marked down between the caller's check and now: do not start a wait nothing will end.
        if !peer.is_up() {
            return Err(ForwardError::PeerDown);
        }
        // The address in use first, then the others in order, so a request does not fail on an address that went away since the
        // last poll while another one answers. Only a refused or timed-out connection moves on; any answer, even an error, is final.
        let first = peer.active.load(Ordering::Relaxed).min(peer.urls.len() - 1);
        let order: Vec<usize> = std::iter::once(first).chain((0..peer.urls.len()).filter(|i| *i != first)).collect();
        let mut last = None;
        for i in order {
            let mut req = self.http.request(method.clone(), format!("{}{path}", peer.urls[i])).body(body.clone());
            if path.starts_with("/v1/cogitator/app/") {
                let mut forwarded = app_headers(headers);
                for name in [VIA_HEADER, CLASS_HEADER, PRIVATE_HEADER, "x-cogitator-job-parent", "content-type"] {
                    forwarded.remove(name);
                }
                for (_, name) in &crate::jobs::STAMP_HEADERS {
                    forwarded.remove(*name);
                }
                req = req.headers(forwarded);
            }
            req = req.header(VIA_HEADER, &self.name);
            let context = crate::jobs::current();
            if let Some(parent) = context.parent_id {
                req = req.header("x-cogitator-job-parent", parent);
            }
            if context.suppress_summary {
                req = req.header(PRIVATE_HEADER, "1");
            } else {
                for (_, name) in &crate::jobs::STAMP_HEADERS {
                    if let Some(value) = headers.get(*name) {
                        req = req.header(*name, value);
                    }
                }
            }
            req = req.header(CLASS_HEADER, match class { Class::Low => "low", Class::Normal => "normal", Class::Interactive => "interactive" });
            if let Some(k) = &peer.key {
                req = req.bearer_auth(k);
            }
            if let Some(ct) = content_type {
                req = req.header(header::CONTENT_TYPE, ct);
            }
            let sent = tokio::select! {
                sent = req.send() => sent,
                _ = gone.changed() => return Err(ForwardError::PeerDown),
            };
            match sent {
                Ok(resp) => {
                    peer.active.store(i, Ordering::Relaxed);
                    return Ok(resp);
                }
                Err(e) if e.is_connect() || e.is_timeout() => last = Some(e),
                Err(e) => return Err(ForwardError::Net(e)),
            }
        }
        Err(ForwardError::Net(last.expect("a peer always has an address")))
    }

    /// Every model the peers that are up report, named `model@peer`, for `/v1/models`.
    pub fn peer_models(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for p in &self.peers {
            let s = p.state.lock().unwrap();
            if s.down {
                continue;
            }
            for m in &s.models {
                let Some(id) = m["id"].as_str() else { continue };
                let mut entry = m.clone();
                entry["id"] = json!(format!("{id}@{}", p.name));
                entry["owned_by"] = json!(p.name);
                entry["host"] = json!(p.name);
                out.push(entry);
            }
        }
        out
    }

    /// What `/api/v1/hosts` shows for the other machines.
    pub fn peer_view(&self) -> Vec<Value> {
        self.peers
            .iter()
            .map(|p| {
                let s = p.state.lock().unwrap();
                json!({
                    "name": p.name,
                    "url": p.url(),
                    "urls": p.urls,
                    "up": !s.down,
                    "error": s.error,
                    "checked_secs_ago": s.checked.map(|t| t.elapsed().as_secs()),
                    "models": s.models,
                    "ledger": s.ledger,
                })
            })
            .collect()
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(1)).build().expect("http client")
}

/// A peer's answer that means "not here, try the next link" rather than the real result.
pub fn should_fail_over(status: u16) -> bool {
    matches!(status, 401 | 403 | 404 | 502 | 503 | 504)
}

/// Returns the request body with its `model` set to `model`: a JSON field, or the `model` part of a multipart form.
pub fn with_model(content_type: Option<&str>, body: &Bytes, model: &str) -> Option<Bytes> {
    if content_type.unwrap_or("").starts_with("multipart/form-data") {
        let needle = b"name=\"model\"";
        let at = body.windows(needle.len()).position(|w| w == needle)? + needle.len();
        let start = at + body[at..].windows(4).position(|w| w == b"\r\n\r\n")? + 4;
        let end = start + body[start..].windows(2).position(|w| w == b"\r\n")?;
        let mut out = Vec::with_capacity(body.len() + model.len());
        out.extend_from_slice(&body[..start]);
        out.extend_from_slice(model.as_bytes());
        out.extend_from_slice(&body[end..]);
        return Some(Bytes::from(out));
    }
    let mut v: Value = serde_json::from_slice(body).ok()?;
    v.as_object_mut()?.insert("model".into(), json!(model));
    serde_json::to_vec(&v).ok().map(Bytes::from)
}

/// Returns the request body with each of `defaults` added to its JSON object unless the client already sent that field.
/// A body that is not a JSON object (a multipart upload, say) is returned as it is.
pub fn with_defaults(content_type: Option<&str>, body: &Bytes, defaults: &std::collections::BTreeMap<String, Value>) -> Bytes {
    if defaults.is_empty() || content_type.unwrap_or("").starts_with("multipart/form-data") {
        return body.clone();
    }
    let Ok(mut v) = serde_json::from_slice::<Value>(body) else { return body.clone() };
    let Some(object) = v.as_object_mut() else { return body.clone() };
    for (key, value) in defaults {
        object.entry(key.clone()).or_insert_with(|| value.clone());
    }
    serde_json::to_vec(&v).map(Bytes::from).unwrap_or_else(|_| body.clone())
}

#[cfg(test)]
mod tests {
    use super::{Fleet, ForwardError, POLL_EVERY, Peer, PeerState, should_fail_over, with_defaults, with_model};
    use axum::body::Bytes;
    use axum::http::Method;
    use cogitator_core::keys::Class;
    use serde_json::{Value, json};
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use tokio::sync::watch;

    #[tokio::test]
    async fn a_forward_stops_waiting_when_its_peer_is_marked_down() {
        // A peer that accepts the connection and never answers, like a machine whose cable was pulled.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        let _held = std::thread::spawn(move || {
            let conn = silent.accept();
            std::thread::sleep(Duration::from_secs(30));
            drop(conn);
        });
        let fleet = Arc::new(Fleet::solo("here"));
        let peer = Arc::new(Peer { name: "there".into(), urls: vec![url], active: AtomicUsize::new(0), key: None, state: Mutex::new(PeerState::default()), down_epoch: watch::channel(0).0 });
        let marker = {
            let (fleet, peer) = (fleet.clone(), peer.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                fleet.mark_down(&peer, "test");
            })
        };
        let began = Instant::now();
        let out = fleet.forward(&peer, Method::POST, "/v1/chat/completions", None, Bytes::from_static(b"{}"), Class::Normal).await;
        marker.await.unwrap();
        assert!(matches!(out, Err(ForwardError::PeerDown)), "the wait ends as soon as the peer is marked down");
        assert!(began.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_forward_to_a_peer_already_down_returns_at_once() {
        let fleet = Fleet::solo("here");
        let peer = Peer { name: "there".into(), urls: vec!["http://127.0.0.1:9".into()], active: AtomicUsize::new(0), key: None, state: Mutex::new(PeerState::default()), down_epoch: watch::channel(0).0 };
        fleet.mark_down(&peer, "test");
        let out = fleet.forward(&peer, Method::POST, "/v1/models", None, Bytes::new(), Class::Normal).await;
        assert!(matches!(out, Err(ForwardError::PeerDown)));
    }

    #[tokio::test]
    async fn capability_polls_keep_the_last_good_document_and_advance_its_generation() {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        let document = Arc::new(Mutex::new(Some(json!({"models": [{"id": "vectors"}]}))));
        let router = Router::new().route("/v1/models", get(|| async { Json(json!({"data": []})) }))
            .route("/v1/cogitator/capabilities", get({
                let document = document.clone();
                move || {
                    let document = document.lock().unwrap().clone();
                    async move { match document { Some(doc) => Json(doc).into_response(), None => axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response() } }
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let peer = Peer { name: "peer".into(), urls: vec![url], active: AtomicUsize::new(0), key: None, state: Mutex::new(PeerState::default()), down_epoch: watch::channel(0).0 };
        let fleet = Fleet::solo("here");
        assert!(peer.spread_capabilities().2);
        fleet.poll(&peer).await;
        let (first, generation, pending) = peer.spread_capabilities();
        assert!(first.is_some());
        assert_eq!(generation, 1);
        assert!(!pending);
        *document.lock().unwrap() = None;
        fleet.poll(&peer).await;
        assert_eq!(peer.capabilities(), first);
        assert_eq!(peer.spread_capabilities(), (first.clone(), generation, true));
        peer.state.lock().unwrap().capabilities_failed = Some(Instant::now() - POLL_EVERY);
        assert!(!peer.spread_capabilities().2);
        *document.lock().unwrap() = Some(json!({"models": [{"id": "replacement"}]}));
        fleet.poll(&peer).await;
        assert_eq!(peer.spread_capabilities(), (document.lock().unwrap().clone(), 2, false));
        server.abort();
    }

    #[test]
    fn defaults_fill_missing_fields_and_never_override_the_clients() {
        let defaults: std::collections::BTreeMap<String, Value> = [("stream".to_string(), json!(false))].into();
        let plain = Bytes::from(r#"{"model":"m","messages":[]}"#);
        let out: Value = serde_json::from_slice(&with_defaults(Some("application/json"), &plain, &defaults)).unwrap();
        assert_eq!(out["stream"], json!(false));
        let streaming = Bytes::from(r#"{"model":"m","stream":true}"#);
        let out: Value = serde_json::from_slice(&with_defaults(Some("application/json"), &streaming, &defaults)).unwrap();
        assert_eq!(out["stream"], json!(true));
        let upload = Bytes::from("--b
name=\"model\"

m
--b--");
        assert_eq!(with_defaults(Some("multipart/form-data; boundary=b"), &upload, &defaults), upload);
    }

    #[test]
    fn a_json_body_gets_the_peers_name_for_the_model() {
        let body = Bytes::from(r#"{"model":"main@bravo","messages":[{"role":"user","content":"hi"}]}"#);
        let out = with_model(Some("application/json"), &body, "gemma-4-e4b-it-qat").unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["model"], "gemma-4-e4b-it-qat");
        assert_eq!(v["messages"][0]["content"], "hi");
    }

    #[test]
    fn a_multipart_form_keeps_its_file_bytes_and_swaps_only_the_model() {
        let body = Bytes::from(
            "--b\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nlisten@bravo\r\n--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nRIFF\0\r\nbytes\r\n--b--\r\n",
        );
        let out = with_model(Some("multipart/form-data; boundary=b"), &body, "parakeet-tdt-0.6b-v3").unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("\r\n\r\nparakeet-tdt-0.6b-v3\r\n--b\r\n"));
        assert!(text.contains("RIFF\0\r\nbytes"));
        assert!(!text.contains("listen@bravo"));
    }

    #[test]
    fn a_body_with_no_model_cannot_be_rewritten() {
        assert!(with_model(Some("application/json"), &Bytes::from("[1]"), "x").is_none());
        assert!(with_model(Some("multipart/form-data; boundary=b"), &Bytes::from("--b--\r\n"), "x").is_none());
    }

    #[test]
    fn only_not_here_statuses_fail_over() {
        for s in [401, 403, 404, 502, 503, 504] {
            assert!(should_fail_over(s));
        }
        for s in [200, 400, 413, 422, 500] {
            assert!(!should_fail_over(s));
        }
    }
}
