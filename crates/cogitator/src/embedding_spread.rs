use super::{AppState, Note, Served, capabilities_document, error, proxy_chain, relay_head, send_local};
use crate::fleet;
use crate::manager::Lease;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use cogitator_core::config::split_member;
use cogitator_core::keys::Class;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const COOLDOWN: Duration = Duration::from_secs(30);
const BULK_INPUTS: usize = 8;
/// An array longer than this per member is handed out in batches of this size, each member taking the next one as it
/// finishes, so a member slower than its estimate holds back one batch rather than a whole share.
const BATCH_INPUTS: usize = 32;

#[derive(Default)]
struct Measurement {
    latency: Option<f64>,
    per_item: Option<f64>,
    failed: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Spread {
    measurements: Mutex<HashMap<String, Measurement>>,
    fingerprints: Mutex<HashMap<String, (Value, Value)>>,
    warned: Mutex<HashSet<(String, String)>>,
}

impl Spread {
    fn healthy(&self, member: &str) -> bool {
        self.measurements.lock().unwrap().get(member).and_then(|m| m.failed).is_none_or(|t| t.elapsed() >= COOLDOWN)
    }

    fn seconds_in(measurements: &HashMap<String, Measurement>, member: &str, per_item: bool) -> f64 {
        let value = |m: &Measurement| if per_item { m.per_item } else { m.latency };
        let seed = measurements.values().filter_map(value).reduce(f64::min).unwrap_or(1.0) * 0.5;
        measurements.get(member).and_then(value).unwrap_or(seed).max(0.000001)
    }

    #[cfg(test)]
    fn seconds(&self, member: &str, per_item: bool) -> f64 {
        Self::seconds_in(&self.measurements.lock().unwrap(), member, per_item)
    }

    fn order(&self, members: &mut [String]) {
        let measurements = self.measurements.lock().unwrap();
        members.sort_by(|a, b| Self::seconds_in(&measurements, a, false).total_cmp(&Self::seconds_in(&measurements, b, false)));
    }

    fn warn(&self, role: &str, reason: &str) {
        if self.warned.lock().unwrap().insert((role.to_string(), reason.to_string())) {
            tracing::warn!(%role, %reason, "embedding spread skipped a member or fell back to the proxy chain");
        }
    }

    fn record(&self, member: &str, started: Instant, elapsed: f64, items: usize, success: bool) {
        let mut measurements = self.measurements.lock().unwrap();
        let m = measurements.entry(member.to_string()).or_default();
        if success {
            let update = |old: Option<f64>, new| Some(old.map_or(new, |old| old * 0.7 + new * 0.3));
            m.latency = update(m.latency, elapsed);
            m.per_item = update(m.per_item, elapsed / items.max(1) as f64);
            if m.failed.is_none_or(|failed| started > failed) { m.failed = None; }
        } else {
            m.failed = Some(Instant::now());
        }
    }

    fn role_fingerprint(&self, role: &str, generation: &Value, fingerprint: &Value) -> Value {
        let mut fingerprints = self.fingerprints.lock().unwrap();
        let (seen, expected) = fingerprints.entry(role.to_string()).or_insert_with(|| (generation.clone(), fingerprint.clone()));
        if seen != generation { *seen = generation.clone(); *expected = fingerprint.clone(); }
        expected.clone()
    }

    fn accepts(&self, role: &str, member: &str, expected: &Value, fingerprint: &Value) -> bool {
        if expected == fingerprint { return true }
        self.warn(role, &format!("{member}: embedding fingerprint differs"));
        false
    }
}

fn fingerprint(document: &Value, id: &str, depth: usize, trust_unhashed: bool) -> Option<Value> {
    if depth > 8 { return None }
    if let Some(role) = document["roles"].as_array().and_then(|roles| roles.iter().find(|r| r["id"] == id)) {
        let members = role["chain"].as_array()?;
        let mut found = None;
        for member in members {
            let member = member.as_str()?;
            if member.contains('@') { continue }
            let next = fingerprint(document, member, depth + 1, trust_unhashed)?;
            if found.as_ref().is_some_and(|f| f != &next) { return None }
            found = Some(next);
        }
        return found;
    }
    let model = document["models"].as_array()?.iter().find(|m| m["id"] == id && m["kind"] == "embedding")?;
    let mut fingerprint = model["fingerprint"].clone();
    if !trust_unhashed && fingerprint["sha256"].as_str().is_none_or(str::is_empty) { return None }
    // Engine aliases do not change the weights or the vector space.
    fingerprint.as_object_mut()?.remove("model");
    Some(fingerprint)
}

fn expected_model(document: &Value, id: &str, served: &str, depth: usize) -> bool {
    if depth > 8 { return false }
    if id == served { return true }
    document["roles"].as_array().and_then(|roles| roles.iter().find(|r| r["id"] == id))
        .and_then(|role| role["chain"].as_array()).is_some_and(|chain| chain.iter().filter_map(Value::as_str)
            .any(|member| !member.contains('@') && expected_model(document, member, served, depth + 1)))
}

fn chunk_sizes(items: usize, seconds: &[f64]) -> Vec<usize> {
    let count = seconds.len().min(items);
    if count == 0 { return Vec::new() }
    let speeds: Vec<_> = seconds[..count].iter().map(|s| 1.0 / s.max(0.000001)).collect();
    let total: f64 = speeds.iter().sum();
    // Every selected member gets work, including members whose speed has not been measured.
    let shares: Vec<_> = speeds.iter().map(|speed| (items - count) as f64 * speed / total).collect();
    let mut sizes: Vec<_> = shares.iter().map(|s| 1 + s.floor() as usize).collect();
    let mut order: Vec<_> = (0..count).collect();
    order.sort_by(|a, b| shares[*b].fract().total_cmp(&shares[*a].fract()));
    let remainder = items - sizes.iter().sum::<usize>();
    for i in order.into_iter().take(remainder) { sizes[i] += 1 }
    sizes
}

fn ordered_data(value: &Value, count: usize) -> Result<Vec<Value>, String> {
    let data = value["data"].as_array().ok_or("embedding answer has no data array")?;
    if data.len() != count { return Err("embedding answer has the wrong number of items".into()) }
    let mut ordered = vec![None; count];
    for row in data {
        let i = row["index"].as_u64().and_then(|i| usize::try_from(i).ok()).filter(|i| *i < count).ok_or("embedding answer has an invalid index")?;
        if !(row["embedding"].is_array() || row["embedding"].is_string()) || ordered[i].replace(row.clone()).is_some() {
            return Err("embedding answer has a missing vector or duplicate index".into());
        }
    }
    ordered.into_iter().map(|row| row.ok_or_else(|| "embedding answer is missing an item".into())).collect()
}

fn reassemble(mut chunks: Vec<(usize, usize, Value)>, model: &str) -> Result<Value, String> {
    chunks.sort_by_key(|(offset, _, _)| *offset);
    let mut answer = chunks.first().ok_or("embedding request has no chunks")?.2.clone();
    let mut data = Vec::new();
    let mut usage = serde_json::Map::new();
    for (offset, count, value) in chunks {
        if offset != data.len() { return Err("embedding chunks are not contiguous".into()) }
        for mut row in ordered_data(&value, count)? {
            row["index"] = json!(data.len());
            data.push(row);
        }
        if let Some(counters) = value["usage"].as_object() {
            for (key, value) in counters {
                let integer = |v: &Value| v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from));
                let Some(n) = integer(value) else { continue };
                let sum = (usage.get(key).and_then(integer).unwrap_or(0) + n).clamp(i64::MIN as i128, u64::MAX as i128);
                usage.insert(key.clone(), if sum < 0 { json!(sum as i64) } else { json!(sum as u64) });
            }
        }
    }
    answer["data"] = json!(data);
    answer["usage"] = json!(usage);
    answer["model"] = json!(model);
    Ok(answer)
}

#[derive(Debug)]
enum Failure {
    Fault(String),
    Skip(String),
    Reply(Box<Response>, bool, bool),
}

impl From<String> for Failure {
    fn from(message: String) -> Self { Self::Fault(message) }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self { Self::Fault(message.to_string()) }
}

impl Failure {
    fn fault(&self) -> bool { matches!(self, Self::Fault(_) | Self::Reply(_, true, _)) }
    fn retry(&self) -> bool { !matches!(self, Self::Reply(_, _, false)) }
    fn message(&self) -> String {
        match self {
            Self::Fault(message) | Self::Skip(message) => message.clone(),
            Self::Reply(response, _, _) => format!("embedding member answered {}", response.status()),
        }
    }
    fn response(self) -> Response {
        match self {
            Self::Reply(response, _, _) => *response,
            failure => {
                let mut response = error(StatusCode::SERVICE_UNAVAILABLE, "embedding_chunk_failed", &failure.message());
                response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
                response
            }
        }
    }
}

fn served(state: &AppState, member: &str, chain: &[String]) -> Served {
    let (name, peer) = split_member(member);
    Served { host: peer.unwrap_or(state.fleet.name()).to_string(), model: name.to_string(), position: chain.iter().position(|m| m == member).map_or(1, |i| i + 1), of: chain.len(), degraded: false }
}

struct Routing<'a> {
    role: &'a str,
    chain: &'a [String],
    woke: Mutex<bool>,
}

async fn send_member(state: &AppState, class: Class, parts: &axum::http::request::Parts, request: &Value, member: &str, routing: &Routing<'_>) -> Result<(reqwest::Response, Option<Lease>), Failure> {
    let (name, peer_name) = split_member(member);
    let mut request = request.clone();
    request["model"] = json!(name);
    let bytes = axum::body::Bytes::from(serde_json::to_vec(&request).map_err(|e| Failure::Skip(e.to_string()))?);
    let path = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/v1/embeddings");
    let mut lease = None;
    let response = match peer_name {
        Some(peer) => {
            let peer = state.fleet.peer(peer).ok_or_else(|| Failure::Skip("embedding peer is not configured".into()))?;
            state.fleet.forward(peer, parts.method.clone(), path, parts.headers.get(header::CONTENT_TYPE), bytes, class).await.map_err(|e| match e {
                fleet::ForwardError::Net(e) if e.is_connect() || e.is_timeout() || e.is_body() || e.is_decode() => Failure::Fault(e.to_string()),
                e => Failure::Skip(e.to_string()),
            })?
        }
        None => {
            if let Some(field) = state.manager.rejected_field(name, &bytes) { return Err(Failure::Skip(format!("engine cannot serve {field}"))) }
            let was_loaded = state.manager.loaded_ids().iter().any(|id| id == name);
            lease = Some(state.manager.ensure_loaded(name, class).await.map_err(|e| Failure::Skip(e.to_string()))?);
            if !was_loaded { *routing.woke.lock().unwrap() = true; }
            let local = lease.as_ref().unwrap();
            match send_local(state, parts, &bytes, path, local).await {
                Ok(response) => response,
                Err(e) => {
                    if local.is_preempted() { return Err(Failure::Skip(e.to_string())) }
                    drop(lease);
                    state.manager.report_dead(name).await;
                    return Err(Failure::Fault(e.to_string()));
                }
            }
        }
    };
    Ok((response, lease))
}

async fn read_body(response: reqwest::Response, lease: &Option<Lease>, gone: &mut Option<tokio::sync::watch::Receiver<u64>>) -> Result<axum::body::Bytes, Failure> {
    if let Some(lease) = lease {
        tokio::select! {
            _ = lease.preempted() => Err(Failure::Skip("embedding request was preempted".into())),
            bytes = response.bytes() => bytes.map_err(|e| Failure::Fault(e.to_string())),
        }
    } else {
        tokio::select! {
            _ = gone.as_mut().unwrap().changed() => Err(Failure::Skip("embedding peer went down during its answer".into())),
            bytes = response.bytes() => bytes.map_err(|e| Failure::Fault(e.to_string())),
        }
    }
}

async fn status_failure(state: &AppState, routing: &Routing<'_>, member: &str, response: reqwest::Response, lease: &Option<Lease>, gone: &mut Option<tokio::sync::watch::Receiver<u64>>) -> Failure {
    let (name, peer) = split_member(member);
    let status = response.status();
    let peer_auth = peer.is_some() && matches!(status.as_u16(), 401 | 403);
    if peer_auth { state.embeddings.warn(routing.role, "peer key rejected; check peer configuration"); }
    let elastic = status == StatusCode::SERVICE_UNAVAILABLE && match peer {
        None => state.manager.is_elastic(name),
        Some(peer) => {
            let served = response.headers().get("x-cogitator-model").and_then(|h| h.to_str().ok()).unwrap_or(name);
            state.fleet.peer(peer).and_then(|p| p.capabilities()).and_then(|doc| doc["models"].as_array().and_then(|models| models.iter().find(|model| model["id"] == served)).map(|model| model["elastic"] == true)).unwrap_or(false)
        }
    };
    let head = relay_head(&response, served(state, member, routing.chain));
    match read_body(response, lease, gone).await {
        Ok(bytes) => Failure::Reply(Box::new(head.body(Body::from(bytes)).unwrap()), status.is_server_error() && !elastic, status.is_server_error() || peer_auth),
        Err(failure) => failure,
    }
}

async fn unsplit(state: &AppState, class: Class, parts: &axum::http::request::Parts, request: &Value, member: &str, routing: &Routing<'_>) -> Result<Response, Failure> {
    let _hold = state.manager.hold(member);
    let (_, peer) = split_member(member);
    let mut gone = peer.and_then(|peer| state.fleet.peer(peer).map(|p| p.watch_down()));
    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(state.manager.spread_timeout_secs(routing.role)), async {
        let (response, lease) = send_member(state, class, parts, request, member, routing).await?;
        if !response.status().is_success() { return Err(status_failure(state, routing, member, response, &lease, &mut gone).await) }
        let mut served = served(state, member, routing.chain);
        if peer.is_some()
            && let Some(model) = response.headers().get("x-cogitator-model").and_then(|h| h.to_str().ok()) { served.model = model.to_string(); }
        let out = relay_head(&response, served);
        let bytes = read_body(response, &lease, &mut gone).await?;
        out.body(Body::from(bytes)).map_err(|e| Failure::Skip(e.to_string()))
    }).await.unwrap_or_else(|_| Err(Failure::Fault("embedding request timed out".into())));
    let count = request["input"].as_array().filter(|input| input.iter().all(Value::is_string)).map_or(1, Vec::len);
    record(state, member, started, count, result.as_ref());
    result
}

fn record<T>(state: &AppState, member: &str, started: Instant, count: usize, result: Result<&T, &Failure>) {
    if result.is_ok() || result.as_ref().is_err_and(|failure| failure.fault()) {
        state.embeddings.record(member, started, started.elapsed().as_secs_f64(), count, result.is_ok());
    }
}

struct Chunk<'a> {
    parts: &'a axum::http::request::Parts,
    request: &'a Value,
    count: usize,
    expected: &'a Value,
    timeout: Duration,
    routing: &'a Routing<'a>,
}

async fn attempt(state: &AppState, class: Class, chunk: &Chunk<'_>, member: &str) -> Result<(Value, String), Failure> {
    let (name, peer_name) = split_member(member);
    let _hold = state.manager.hold(member);
    let mut gone = peer_name.and_then(|peer| state.fleet.peer(peer).map(|p| p.watch_down()));
    let started = Instant::now();
    let result = tokio::time::timeout(chunk.timeout, async {
        let (response, lease) = send_member(state, class, chunk.parts, chunk.request, member, chunk.routing).await?;
        if !response.status().is_success() { return Err(status_failure(state, chunk.routing, member, response, &lease, &mut gone).await) }
        let served_model = match response.headers().get("x-cogitator-model").and_then(|h| h.to_str().ok()) {
            Some(model) => model,
            None if peer_name.is_none() => name,
            None => return Err("embedding peer did not report its served model".into()),
        }.to_string();
        let bytes = read_body(response, &lease, &mut gone).await?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| Failure::Fault(e.to_string()))?;
        let document = match peer_name {
            Some(peer) => state.fleet.peer(peer).and_then(|p| p.capabilities()),
            None => Some(capabilities_document(state)),
        };
        let document = document.ok_or("embedding member no longer reports capabilities")?;
        if !expected_model(&document, name, &served_model, 0) { return Err(format!("embedding member served {served_model}, expected {name}").into()) }
        if fingerprint(&document, &served_model, 0, state.manager.trust_unhashed(chunk.routing.role)).as_ref() != Some(chunk.expected) {
            return Err("embedding member's weights fingerprint changed".into());
        }
        for row in ordered_data(&value, chunk.count)? { vector_len(&row["embedding"])?; }
        Ok((value, served_model))
    }).await.unwrap_or_else(|_| Err("embedding chunk timed out".into()));
    record(state, member, started, chunk.count, result.as_ref());
    result
}

fn vector_len(vector: &Value) -> Result<usize, String> {
    if let Some(vector) = vector.as_array() { return Ok(vector.len()) }
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(vector.as_str().ok_or("embedding vector is missing")?).map_err(|e| e.to_string())?;
    if bytes.len() % 4 != 0 { return Err("embedding base64 vector has an invalid length".into()) }
    Ok(bytes.len() / 4)
}

/// What every chunk of one split request shares.
struct Work<'a> {
    state: &'a AppState,
    class: Class,
    parts: &'a axum::http::request::Parts,
    request: &'a Value,
    input: &'a [Value],
    members: &'a [String],
    expected: &'a Value,
    timeout: Duration,
    routing: &'a Routing<'a>,
    skipped: &'a Mutex<HashSet<String>>,
}

type ChunkResult = Result<(usize, usize, String, Value, String, Vec<String>), (Failure, Vec<String>)>;

impl Work<'_> {
    /// Embeds `size` inputs from `offset` on `first`, retrying once on another member.
    async fn chunk(&self, offset: usize, size: usize, first: String) -> ChunkResult {
        let mut body = self.request.clone();
        body["input"] = json!(&self.input[offset..offset + size]);
        let chunk = Chunk { parts: self.parts, request: &body, count: size, expected: self.expected, timeout: self.timeout, routing: self.routing };
        // A sibling chunk can mark a member failed while this chunk waits for an answer.
        let alternatives = || available(self.state, self.members).into_iter().filter(|m| !self.skipped.lock().unwrap().contains(m)).collect();
        retry_once(&first, alternatives, |member| {
            let chunk = &chunk;
            async move {
                if !self.state.embeddings.healthy(&member) { return Err(Failure::Skip("embedding member is cooling down".into())) }
                let result = attempt(self.state, self.class, chunk, &member).await;
                if result.as_ref().is_err_and(|failure| !failure.fault() && failure.retry()) { self.skipped.lock().unwrap().insert(member); }
                result
            }
        }).await.map(|(member, (value, model), tried)| (offset, size, member, value, model, tried))
    }
}

async fn retry_once<T, A, F, Fut>(first: &str, mut alternatives: A, mut send: F) -> Result<(String, T, Vec<String>), (Failure, Vec<String>)>
where A: FnMut() -> Vec<String>, F: FnMut(String) -> Fut, Fut: std::future::Future<Output = Result<T, Failure>> {
    match send(first.to_string()).await {
        Ok(value) => Ok((first.to_string(), value, Vec::new())),
        Err(first_error) => {
            if !first_error.retry() { return Err((first_error, Vec::new())) }
            let tried = vec![format!("{first}: {}", first_error.message())];
            let Some(next) = alternatives().into_iter().find(|member| member.as_str() != first) else { return Err((first_error, tried)) };
            match send(next.clone()).await {
                Ok(value) => Ok((next, value, tried)),
                Err(failure) => Err((failure, tried)),
            }
        }
    }
}

fn available(state: &AppState, members: &[String]) -> Vec<String> {
    let mut members: Vec<_> = members.iter().filter(|member| state.embeddings.healthy(member) && split_member(member).1.is_none_or(|peer| state.fleet.peer(peer).is_some_and(|p| p.is_up()))).cloned().collect();
    state.embeddings.order(&mut members);
    members
}

pub(super) async fn run(state: &AppState, class: Class, parts: &axum::http::request::Parts, bytes: axum::body::Bytes, asked: &str, chain: Vec<String>, note: &mut Note) -> Response {
    let mut request: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return error(StatusCode::BAD_REQUEST, "bad_request", "embedding request must be JSON"),
    };
    if request["input"].as_array().is_some_and(|input| input.is_empty() || input.iter().any(Value::is_array)) {
        return error(StatusCode::BAD_REQUEST, "bad_request", "embedding input must be nonempty strings or a flat token array");
    }
    let local = capabilities_document(state);
    let forwarded = parts.headers.contains_key(fleet::VIA_HEADER);
    let eligible_chain = if state.fleet.refuses_degrade(asked) { &chain[..1] } else { &chain[..] };
    let mut documents = Vec::new();
    let mut generation = Vec::new();
    let mut pending = false;
    for member in eligible_chain {
        let (name, peer) = split_member(member);
        let doc = match peer {
            Some(_) if forwarded => continue,
            Some(peer) => state.fleet.peer(peer).and_then(|p| {
                let (doc, epoch, waiting) = p.spread_capabilities();
                generation.push(json!([peer, epoch]));
                pending |= waiting;
                doc
            }),
            None => Some(local.clone()),
        };
        if let Some(f) = doc.and_then(|doc| fingerprint(&doc, name, 0, state.manager.trust_unhashed(asked))) {
            documents.push((member.clone(), f));
        }
    }
    generation.push(json!(documents));
    let generation = json!(generation);
    let expected = documents.first().map(|(_, f)| state.embeddings.role_fingerprint(asked, &generation, f));
    let mut members = Vec::new();
    // Chain order defines the vector space independently of latency and cooldowns.
    for (member, f) in documents {
        if state.embeddings.accepts(asked, &member, expected.as_ref().unwrap(), &f) { members.push(member) }
    }
    let mut healthy = available(state, &members);
    if pending || healthy.is_empty() {
        let reason = if pending { "capabilities poll is pending or recently failed" } else { "no eligible healthy member has a comparable fingerprint" };
        state.embeddings.warn(asked, reason);
        return proxy_chain(state, class, parts, bytes, asked, eligible_chain.to_vec(), false, note).await;
    }
    let input = request["input"].as_array();
    let split = input.is_some_and(|input| input.len() >= BULK_INPUTS && input.iter().all(Value::is_string)) && healthy.len() >= 2;
    let routing = Routing { role: asked, chain: &chain, woke: Mutex::new(false) };
    if !split {
        state.manager.order_by_load(&mut healthy);
        let mut last_failure = None;
        for member in healthy {
            if !state.embeddings.healthy(&member) { continue }
            let result = unsplit(state, class, parts, &request, &member, &routing).await;
            note.woke |= *routing.woke.lock().unwrap();
            match result {
                Ok(response) => return response,
                Err(failure) => {
                    note.tried.push(format!("{member}: {}", failure.message()));
                    if !failure.retry() { return failure.response() }
                    last_failure = Some(failure);
                }
            }
        }
        return last_failure.unwrap_or_else(|| Failure::Skip("no eligible embedding member".into())).response();
    }
    healthy.sort_by_key(|member| chain.iter().position(|m| m == member));
    let input = request.as_object_mut().unwrap().remove("input").unwrap();
    let input = input.as_array().unwrap();
    let count = input.len();
    let expected = expected.unwrap();
    let timeout = Duration::from_secs(state.manager.spread_timeout_secs(asked));
    let skipped = Mutex::new(HashSet::new());
    let work = Work { state, class, parts, request: &request, input, members: &members, expected: &expected, timeout, routing: &routing, skipped: &skipped };
    let results = if count > healthy.len() * BATCH_INPUTS {
        let queue = Mutex::new((0..count).step_by(BATCH_INPUTS).collect::<VecDeque<_>>());
        let workers = healthy.iter().map(|member| {
            let (work, queue) = (&work, &queue);
            async move {
                let mut done = Vec::new();
                while state.embeddings.healthy(member) && !work.skipped.lock().unwrap().contains(member) {
                    let Some(offset) = queue.lock().unwrap().pop_front() else { break };
                    let result = work.chunk(offset, BATCH_INPUTS.min(count - offset), member.clone()).await;
                    let failed = result.is_err();
                    done.push(result);
                    if failed {
                        queue.lock().unwrap().clear();
                        break;
                    }
                }
                done
            }
        });
        let mut results: Vec<_> = futures_util::future::join_all(workers).await.into_iter().flatten().collect();
        // Every member stopped taking work before the batches ran out.
        if !queue.lock().unwrap().is_empty() && results.iter().all(Result::is_ok) {
            results.push(Err((Failure::Skip("no eligible embedding member".into()), Vec::new())));
        }
        results
    } else {
        let seconds = {
            let measurements = state.embeddings.measurements.lock().unwrap();
            healthy.iter().map(|m| Spread::seconds_in(&measurements, m, true)).collect::<Vec<_>>()
        };
        let mut offset = 0;
        let shares = chunk_sizes(count, &seconds).into_iter().enumerate().map(|(i, size)| {
            let start = offset;
            offset += size;
            work.chunk(start, size, healthy[i].clone())
        }).collect::<Vec<_>>();
        futures_util::future::join_all(shares).await
    };
    note.woke |= *routing.woke.lock().unwrap();
    let mut chunks = Vec::new();
    let mut hosts = Vec::new();
    let mut models = Vec::new();
    let mut positions = Vec::new();
    let mut failure = None;
    for result in results {
        let (offset, size, member, value, model, tried) = match result {
            Ok(result) => result,
            Err((e, tried)) => {
                note.tried.extend(tried);
                note.tried.push(e.message());
                if failure.is_none() || !e.retry() { failure = Some(e); }
                continue;
            }
        };
        note.tried.extend(tried);
        let (_, peer) = split_member(&member);
        let host = peer.unwrap_or(state.fleet.name()).to_string();
        if !hosts.contains(&host) { hosts.push(host) }
        if !models.contains(&model) { models.push(model) }
        let position = format!("{}/{}", chain.iter().position(|m| m == &member).map_or(1, |i| i + 1), chain.len());
        if !positions.contains(&position) { positions.push(position) }
        chunks.push((offset, size, value, member));
    }
    if let Some(failure) = failure { return failure.response() }
    let mut length = None;
    for (_, size, value, member) in &chunks {
        for row in ordered_data(value, *size).unwrap() {
            let next = vector_len(&row["embedding"]).unwrap();
            if *length.get_or_insert(next) != next {
                state.embeddings.record(member, Instant::now(), 0.0, *size, false);
                return error(StatusCode::BAD_GATEWAY, "embedding_dimension_mismatch", "embedding members returned different vector lengths");
            }
        }
    }
    match reassemble(chunks.into_iter().map(|(offset, size, value, _)| (offset, size, value)).collect(), asked) {
        Ok(value) => {
            let mut response = axum::Json(value).into_response();
            for (key, value) in [("x-cogitator-host", hosts.join(",")), ("x-cogitator-model", models.join(",")), ("x-cogitator-chain-position", positions.join(","))] {
                if let Ok(value) = HeaderValue::from_str(&value) { response.headers_mut().insert(key, value); }
            }
            response
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, "embedding_chunk_failed", &e),
    }
}

#[cfg(test)]
mod tests {
    use super::{COOLDOWN, Spread, chunk_sizes, expected_model, fingerprint, reassemble, retry_once, vector_len};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    #[test]
    fn chunks_cover_every_input_and_favor_faster_members() {
        assert_eq!(chunk_sizes(8, &[1.0, 1.0]), vec![4, 4]);
        assert_eq!(chunk_sizes(11, &[1.0; 3]), vec![4, 4, 3]);
        assert_eq!(chunk_sizes(10, &[1.0, 3.0]), vec![7, 3]);
        assert_eq!(chunk_sizes(2, &[1.0; 4]), vec![1, 1]);
        for count in 8..100 {
            let sizes = chunk_sizes(count, &[0.1, 2.0, 0.7]);
            assert_eq!(sizes.iter().sum::<usize>(), count);
            assert!(sizes.iter().all(|size| *size > 0));
        }
    }

    fn answer(indices: &[usize]) -> Value {
        json!({"object": "list", "model": "weights", "data": indices.iter().map(|i| json!({"object": "embedding", "index": i, "embedding": [i]})).collect::<Vec<_>>(), "usage": {"prompt_tokens": indices.len(), "total_tokens": indices.len()}})
    }

    #[test]
    fn reassembly_restores_chunk_and_row_order_and_sums_usage() {
        let value = reassemble(vec![(2, 1, answer(&[0])), (0, 2, answer(&[1, 0]))], "role").unwrap();
        assert_eq!(value["model"], "role");
        assert_eq!(value["usage"], json!({"prompt_tokens": 3, "total_tokens": 3}));
        assert_eq!(value["data"].as_array().unwrap().iter().map(|row| (row["index"].as_u64().unwrap(), row["embedding"][0].as_u64().unwrap())).collect::<Vec<_>>(), vec![(0, 0), (1, 1), (2, 0)]);
        assert!(reassemble(vec![(0, 2, answer(&[0, 0]))], "role").is_err());
        assert!(reassemble(vec![(0, 2, answer(&[0]))], "role").is_err());
        assert!(reassemble(vec![(1, 1, answer(&[0]))], "role").is_err());
    }

    #[test]
    fn usage_defaults_to_empty_skips_nonintegers_and_never_fails_on_overflow() {
        let mut first = answer(&[0]);
        first.as_object_mut().unwrap().remove("usage");
        assert_eq!(reassemble(vec![(0, 1, first.clone())], "role").unwrap()["usage"], json!({}));
        first["usage"] = json!({"tokens": 2, "signed": -3, "fraction": 1.5, "text": "2", "overflow": u64::MAX});
        let mut second = answer(&[0]);
        second["usage"] = json!({"tokens": 3, "signed": 1, "fraction": 0.5, "overflow": 1});
        assert_eq!(reassemble(vec![(0, 1, first), (1, 1, second)], "role").unwrap()["usage"], json!({"tokens": 5, "signed": -2, "overflow": u64::MAX}));
    }

    #[test]
    fn unknown_hashes_require_trust_and_new_poll_generations_replace_the_fingerprint() {
        let doc = json!({"models": [{"id": "a", "kind": "embedding", "fingerprint": {"model": "a", "sha256": null}}]});
        assert_eq!(fingerprint(&doc, "a", 0, true), Some(json!({"sha256": null})));
        assert!(fingerprint(&doc, "a", 0, false).is_none());
        let spread = Spread::default();
        let first = spread.role_fingerprint("role", &json!(1), &json!({"sha256": "old"}));
        assert!(!spread.accepts("role", "a", &first, &json!({"sha256": "new"})));
        let next = spread.role_fingerprint("role", &json!(2), &json!({"sha256": "new"}));
        assert!(spread.accepts("role", "a", &next, &json!({"sha256": "new"})));
        assert!(spread.accepts("role", "a", &first, &json!({"sha256": "old"})));
    }

    #[test]
    fn vector_lengths_support_float_arrays_and_base64_and_reject_malformed_bytes() {
        assert_eq!(vector_len(&json!([0.0, 1.0])).unwrap(), 2);
        assert_eq!(vector_len(&json!("AAAAAAAAgD8=")).unwrap(), 2);
        assert!(vector_len(&json!("AA==")).is_err());
        assert!(vector_len(&json!("bad!")).is_err());
    }

    #[tokio::test]
    async fn upstream_statuses_keep_their_body_and_only_member_faults_cool() {
        use axum::{Router, routing::get};
        use super::{AppState, Body, Routing, StatusCode, record, status_failure};
        use crate::manager::Manager;
        let dir = tempfile::tempdir().unwrap();
        let config = format!("data_dir = '{}'\n[[engines]]\nid = 'elastic'\ncommand = 'unused'\nport = 9000\nmemory_mb = 1\nelastic = true\n", dir.path().display().to_string().replace('\\', "/"));
        let cfg = toml::from_str(&config).unwrap();
        let state: AppState = super::super::app_state(Manager::new(&cfg), dir.path().join("keys.json")).unwrap();
        for (member, status, fault, retry) in [("elastic", 503, false, true), ("engine", 400, false, false), ("engine", 401, false, false), ("engine", 403, false, false), ("engine", 429, false, false), ("engine", 500, true, true), ("vectors@peer", 403, false, true)] {
            let router = Router::new().route("/", get(move || async move { axum::http::Response::builder().status(status).header("content-type", "text/plain").body(Body::from(" exact body\n")).unwrap() }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let response = reqwest::get(url).await.unwrap();
            let (_sender, receiver) = tokio::sync::watch::channel(0);
            let mut gone = Some(receiver);
            let chain = vec![member.to_string()];
            let routing = Routing { role: "role", chain: &chain, woke: Default::default() };
            let failure = status_failure(&state, &routing, member, response, &None, &mut gone).await;
            assert_eq!(failure.fault(), fault);
            assert_eq!(failure.retry(), retry);
            record(&state, member, Instant::now(), 1, Err::<&(), _>(&failure));
            assert_eq!(state.embeddings.healthy(member), !fault);
            let response = failure.response();
            assert_eq!(response.status(), StatusCode::from_u16(status).unwrap());
            assert_eq!(response.headers()["content-type"], "text/plain");
            assert_eq!(axum::body::to_bytes(response.into_body(), 1024).await.unwrap(), " exact body\n");
            state.embeddings.measurements.lock().unwrap().clear();
            server.abort();
        }
        assert_eq!(state.embeddings.warned.lock().unwrap().iter().filter(|(role, reason)| role == "role" && reason.contains("peer key")).count(), 1);
    }

    #[test]
    fn latency_uses_chain_ties_probes_unknown_members_and_cools_failures() {
        let spread = Spread::default();
        let mut members = vec!["a".into(), "b".into()];
        spread.order(&mut members);
        assert_eq!(members, vec!["a", "b"]);
        spread.record("a", Instant::now(), 2.0, 1, true);
        spread.order(&mut members);
        assert_eq!(members, vec!["b", "a"]);
        spread.record("b", Instant::now(), 3.0, 1, true);
        spread.order(&mut members);
        assert_eq!(members, vec!["a", "b"]);
        spread.record("b", Instant::now(), 1.0, 1, true);
        assert!((spread.seconds("b", false) - 2.4).abs() < 0.000001);
        spread.record("a", Instant::now(), 0.0, 1, false);
        assert!(!spread.healthy("a"));
        spread.measurements.lock().unwrap().get_mut("a").unwrap().failed = Some(Instant::now() - COOLDOWN);
        assert!(spread.healthy("a"));
    }

    #[test]
    fn a_success_started_before_a_failure_does_not_clear_its_cooldown() {
        let spread = Spread::default();
        let started = Instant::now() - Duration::from_secs(1);
        spread.record("a", started, 0.0, 1, false);
        let failed = spread.measurements.lock().unwrap()["a"].failed.unwrap();
        spread.record("a", started, 2.0, 1, true);
        assert!(!spread.healthy("a"));
        assert_eq!(spread.measurements.lock().unwrap()["a"].failed, Some(failed));
        spread.record("a", failed, 1.0, 1, true);
        assert!(!spread.healthy("a"));
        spread.record("a", failed + Duration::from_nanos(1), 1.0, 1, true);
        assert!(spread.healthy("a"));
    }

    #[test]
    fn different_or_missing_weights_are_excluded_and_warned_once() {
        let spread = Spread::default();
        assert!(spread.accepts("role", "a", &json!({"sha256": "same"}), &json!({"sha256": "same"})));
        for _ in 0..2 { assert!(!spread.accepts("role", "b", &json!({"sha256": "same"}), &json!({"sha256": "different"}))); }
        assert_eq!(spread.warned.lock().unwrap().len(), 1);
        assert!(fingerprint(&json!({"models": [{"id": "a", "kind": "embedding", "fingerprint": {"sha256": null}}]}), "a", 0, false).is_none());
        let doc = json!({"models": [{"id": "a", "kind": "embedding", "fingerprint": {"model": "a", "sha256": "same"}}], "roles": [{"id": "role", "chain": ["a"]}]});
        assert_eq!(fingerprint(&doc, "role", 0, false), Some(json!({"sha256": "same"})));
        assert!(expected_model(&doc, "role", "a", 0));
        assert!(expected_model(&doc, "a", "a", 0));
        assert!(!expected_model(&doc, "role", "fallback", 0));
        assert!(!expected_model(&doc, "a", "fallback", 0));
    }

    #[tokio::test]
    async fn a_failed_chunk_retries_on_a_different_member_only_once() {
        let mut sent = Vec::new();
        let result = retry_once("a", || vec!["a".into(), "b".into(), "c".into()], |member| {
            sent.push(member.clone());
            std::future::ready(if member == "a" { Err("failed".into()) } else { Ok(7) })
        }).await.unwrap();
        assert_eq!(result.0, "b");
        assert_eq!(result.1, 7);
        assert_eq!(result.2, vec!["a: failed"]);
        assert_eq!(sent, vec!["a", "b"]);
        let mut sent = Vec::new();
        let result = retry_once::<(), _, _, _>("a", || vec!["b".into(), "c".into()], |member| {
            sent.push(member);
            std::future::ready(Err("failed".into()))
        }).await;
        assert!(result.is_err());
        assert_eq!(sent, vec!["a", "b"]);
    }
}
