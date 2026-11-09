use super::*;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const COOLDOWN: Duration = Duration::from_secs(30);
const BULK_INPUTS: usize = 8;

#[derive(Default)]
struct Measurement {
    latency: Option<f64>,
    per_item: Option<f64>,
    failed: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Spread {
    measurements: Mutex<HashMap<String, Measurement>>,
    fingerprints: Mutex<HashMap<String, Value>>,
    warned: Mutex<HashSet<(String, String)>>,
}

impl Spread {
    fn healthy(&self, member: &str) -> bool {
        self.measurements.lock().unwrap().get(member).and_then(|m| m.failed).is_none_or(|t| t.elapsed() >= COOLDOWN)
    }

    fn seconds(&self, member: &str, per_item: bool) -> f64 {
        let measurements = self.measurements.lock().unwrap();
        let value = |m: &Measurement| if per_item { m.per_item } else { m.latency };
        let seed = measurements.values().filter_map(value).reduce(f64::min).unwrap_or(1.0) * 0.5;
        measurements.get(member).and_then(value).unwrap_or(seed).max(0.000001)
    }

    fn order(&self, members: &mut [String]) {
        members.sort_by(|a, b| self.seconds(a, false).total_cmp(&self.seconds(b, false)));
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

    fn accepts(&self, role: &str, member: &str, fingerprint: &Value) -> bool {
        let mut fingerprints = self.fingerprints.lock().unwrap();
        let expected = fingerprints.entry(role.to_string()).or_insert_with(|| fingerprint.clone());
        if expected == fingerprint { return true }
        if self.warned.lock().unwrap().insert((role.to_string(), member.to_string())) {
            tracing::warn!(%role, %member, "embedding fingerprint differs; member excluded from spread");
        }
        false
    }
}

fn fingerprint(document: &Value, id: &str, depth: usize) -> Option<Value> {
    if depth > 8 { return None }
    if let Some(role) = document["roles"].as_array().and_then(|roles| roles.iter().find(|r| r["id"] == id)) {
        let members = role["chain"].as_array()?;
        let mut found = None;
        for member in members {
            let member = member.as_str()?;
            if member.contains('@') { continue }
            let next = fingerprint(document, member, depth + 1)?;
            if found.as_ref().is_some_and(|f| f != &next) { return None }
            found = Some(next);
        }
        return found;
    }
    let model = document["models"].as_array()?.iter().find(|m| m["id"] == id && m["kind"] == "embedding")?;
    let mut fingerprint = model["fingerprint"].clone();
    if fingerprint["sha256"].as_str().is_none_or(str::is_empty) { return None }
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
        for (key, value) in value["usage"].as_object().ok_or("embedding answer has no usage object")? {
            let n = value.as_u64().ok_or("embedding usage is not an unsigned integer")?;
            let sum = usage.get(key).and_then(Value::as_u64).unwrap_or(0).checked_add(n).ok_or("embedding usage overflow")?;
            usage.insert(key.clone(), json!(sum));
        }
    }
    answer["data"] = json!(data);
    answer["usage"] = json!(usage);
    answer["model"] = json!(model);
    Ok(answer)
}

async fn send_member(state: &AppState, class: Class, parts: &axum::http::request::Parts, request: &Value, member: &str) -> Result<(reqwest::Response, Option<Lease>), String> {
    let (name, peer_name) = split_member(member);
    let mut request = request.clone();
    request["model"] = json!(name);
    let bytes = axum::body::Bytes::from(serde_json::to_vec(&request).map_err(|e| e.to_string())?);
    let path = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/v1/embeddings");
    let mut lease = None;
    let response = match peer_name {
        Some(peer) => {
            let peer = state.fleet.peer(peer).ok_or("embedding peer is not configured")?;
            state.fleet.forward(peer, parts.method.clone(), path, parts.headers.get(header::CONTENT_TYPE), bytes, class).await.map_err(|e| e.to_string())?
        }
        None => {
            if let Some(field) = state.manager.rejected_field(name, &bytes) { return Err(format!("engine cannot serve {field}")) }
            lease = Some(state.manager.ensure_loaded(name, class).await.map_err(|e| e.to_string())?);
            let local = lease.as_ref().unwrap();
            let sent = send_local(state, parts, &bytes, path, local).await;
            match sent {
                Ok(response) => response,
                Err(e) => {
                    if !local.is_preempted() {
                        drop(lease);
                        state.manager.report_dead(name).await;
                    }
                    return Err(e.to_string());
                }
            }
        }
    };
    Ok((response, lease))
}

async fn unsplit(state: &AppState, class: Class, parts: &axum::http::request::Parts, request: &Value, member: &str, served: Served, last: bool) -> Result<Response, String> {
    let _hold = state.manager.hold(member);
    let (name, peer) = split_member(member);
    let mut gone = peer.and_then(|peer| state.fleet.peer(peer).map(|p| p.watch_down()));
    let started = Instant::now();
    let result = async {
        let (response, lease) = send_member(state, class, parts, request, member).await?;
        let fail_over = if peer.is_some() { fleet::should_fail_over(response.status().as_u16()) } else {
            (response.status() == StatusCode::SERVICE_UNAVAILABLE && state.manager.is_elastic(name)) || (response.status().is_server_error() && !last)
        };
        if fail_over { return Err(format!("embedding member answered {}", response.status())) }
        let mut served = served;
        if peer.is_some()
            && let Some(model) = response.headers().get("x-cogitator-model").and_then(|h| h.to_str().ok()) { served.model = model.to_string(); }
        let out = relay_head(&response, served);
        let bytes = if let Some(lease) = &lease {
            tokio::select! {
                _ = lease.preempted() => return Err("embedding request was preempted".into()),
                bytes = response.bytes() => bytes.map_err(|e| e.to_string())?,
            }
        } else {
            tokio::select! {
                _ = gone.as_mut().unwrap().changed() => return Err("embedding peer went down during its answer".into()),
                bytes = response.bytes() => bytes.map_err(|e| e.to_string())?,
            }
        };
        out.body(Body::from(bytes)).map_err(|e| e.to_string())
    }.await;
    let count = request["input"].as_array().filter(|input| input.iter().all(Value::is_string)).map_or(1, Vec::len);
    state.embeddings.record(member, started, started.elapsed().as_secs_f64(), count, result.is_ok());
    result
}

struct Chunk<'a> {
    parts: &'a axum::http::request::Parts,
    request: &'a Value,
    count: usize,
    expected: &'a Value,
    timeout: Duration,
}

async fn attempt(state: &AppState, class: Class, chunk: &Chunk<'_>, member: &str) -> Result<(Value, String), String> {
    let (name, peer_name) = split_member(member);
    let _hold = state.manager.hold(member);
    let mut gone = peer_name.and_then(|peer| state.fleet.peer(peer).map(|p| p.watch_down()));
    let started = Instant::now();
    let result = tokio::time::timeout(chunk.timeout, async {
        let (response, lease) = send_member(state, class, chunk.parts, chunk.request, member).await?;
        if !response.status().is_success() { return Err(format!("embedding member answered {}", response.status())) }
        let served_model = match response.headers().get("x-cogitator-model").and_then(|h| h.to_str().ok()) {
            Some(model) => model,
            None if peer_name.is_none() => name,
            None => return Err("embedding peer did not report its served model".into()),
        }.to_string();
        let value: Value = if let Some(lease) = &lease {
            tokio::select! {
                _ = lease.preempted() => return Err("embedding chunk was preempted".into()),
                value = response.json() => value.map_err(|e| e.to_string())?,
            }
        } else {
            tokio::select! {
                _ = gone.as_mut().unwrap().changed() => return Err("embedding peer went down during its answer".into()),
                value = response.json() => value.map_err(|e| e.to_string())?,
            }
        };
        let document = match peer_name {
            Some(peer) => state.fleet.peer(peer).and_then(|p| p.capabilities()),
            None => Some(capabilities_document(state)),
        };
        let document = document.ok_or("embedding member no longer reports capabilities")?;
        if !expected_model(&document, name, &served_model, 0) { return Err(format!("embedding member served {served_model}, expected {name}")) }
        if fingerprint(&document, &served_model, 0).as_ref() != Some(chunk.expected) {
            return Err("embedding member's weights fingerprint changed".into());
        }
        ordered_data(&value, chunk.count)?;
        if !value["usage"].as_object().is_some_and(|u| u.values().all(|v| v.as_u64().is_some())) {
            return Err("embedding answer has invalid usage".into());
        }
        Ok((value, served_model))
    }).await.unwrap_or_else(|_| Err("embedding chunk timed out".into()));
    state.embeddings.record(member, started, started.elapsed().as_secs_f64(), chunk.count, result.is_ok());
    result
}

async fn retry_once<T, A, F, Fut>(first: &str, mut alternatives: A, mut send: F) -> Result<(String, T), String>
where A: FnMut() -> Vec<String>, F: FnMut(String) -> Fut, Fut: std::future::Future<Output = Result<T, String>> {
    match send(first.to_string()).await {
        Ok(value) => Ok((first.to_string(), value)),
        Err(first_error) => {
            let next = alternatives().into_iter().find(|member| member.as_str() != first).ok_or_else(|| format!("{first}: {first_error}; no healthy retry member"))?;
            send(next.clone()).await.map(|value| (next.clone(), value)).map_err(|e| format!("{first}: {first_error}; {next}: {e}"))
        }
    }
}

fn available(state: &AppState, members: &[String]) -> Vec<String> {
    let mut members: Vec<_> = members.iter().filter(|member| state.embeddings.healthy(member) && split_member(member).1.is_none_or(|peer| state.fleet.peer(peer).is_some_and(|p| p.is_up()))).cloned().collect();
    state.embeddings.order(&mut members);
    members
}

pub(super) async fn run(state: &AppState, class: Class, parts: &axum::http::request::Parts, bytes: axum::body::Bytes, asked: &str, chain: Vec<String>, note: &mut Note) -> Response {
    let request: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return error(StatusCode::BAD_REQUEST, "bad_request", "embedding request must be JSON"),
    };
    let local = capabilities_document(state);
    let forwarded = parts.headers.contains_key(fleet::VIA_HEADER);
    let mut members = Vec::new();
    // Chain order defines the vector space independently of latency and cooldowns.
    for member in &chain {
        let (name, peer) = split_member(member);
        let doc = match peer {
            Some(_) if forwarded => continue,
            Some(peer) => state.fleet.peer(peer).and_then(|p| p.capabilities()),
            None => Some(local.clone()),
        };
        if let Some(f) = doc.and_then(|doc| fingerprint(&doc, name, 0))
            && state.embeddings.accepts(asked, member, &f)
        {
            members.push(member.clone());
        }
    }
    let mut healthy = available(state, &members);
    if healthy.is_empty() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "embedding_unavailable", "no healthy embedding member reports a matching weights fingerprint");
    }
    let input = request["input"].as_array();
    let split = input.is_some_and(|input| input.len() >= BULK_INPUTS && input.iter().all(Value::is_string)) && healthy.len() >= 2;
    if !split {
        let count = healthy.len();
        for (i, member) in healthy.into_iter().enumerate() {
            if !state.embeddings.healthy(&member) { continue }
            let (name, peer) = split_member(&member);
            let served = Served { host: peer.unwrap_or(state.fleet.name()).to_string(), model: name.to_string(), position: chain.iter().position(|m| m == &member).unwrap() + 1, of: chain.len(), degraded: false };
            match unsplit(state, class, parts, &request, &member, served, i + 1 == count).await {
                Ok(response) => return response,
                Err(e) => note.tried.push(format!("{member}: {e}")),
            }
        }
        return error(StatusCode::SERVICE_UNAVAILABLE, "embedding_chunk_failed", &format!("embedding request failed: {}", note.tried.join("; ")));
    }
    healthy.sort_by_key(|member| chain.iter().position(|m| m == member));
    let input = input.unwrap();
    let count = input.len();
    let sizes = chunk_sizes(count, &healthy.iter().map(|m| state.embeddings.seconds(m, true)).collect::<Vec<_>>());
    let expected = state.embeddings.fingerprints.lock().unwrap()[asked].clone();
    let timeout = Duration::from_secs(state.manager.spread_timeout_secs(asked));
    let mut offset = 0;
    let work: Vec<_> = sizes.into_iter().enumerate().map(|(i, size)| {
        let start = offset;
        offset += size;
        let mut body = request.clone();
        body["input"] = json!(&input[start..offset]);
        (start, size, body, healthy[i].clone())
    }).collect();
    let results = futures_util::future::join_all(work.into_iter().map(|(offset, size, body, first)| {
        let members = &members;
        let expected = &expected;
        async move {
            let chunk = Chunk { parts, request: &body, count: size, expected, timeout };
            // A sibling chunk can mark a member failed while this chunk waits for an answer.
            retry_once(&first, || available(state, members), |member| {
                let chunk = &chunk;
                async move {
                    if !state.embeddings.healthy(&member) { return Err("embedding member is cooling down".into()) }
                    attempt(state, class, chunk, &member).await
                }
            }).await.map(|(member, (value, model))| (offset, size, member, value, model))
        }
    })).await;
    let mut chunks = Vec::new();
    let mut hosts = Vec::new();
    let mut models = Vec::new();
    let mut positions = Vec::new();
    for result in results {
        let (offset, size, member, value, model) = match result {
            Ok(result) => result,
            Err(e) => {
                note.tried.push(e.clone());
                return error(StatusCode::SERVICE_UNAVAILABLE, "embedding_chunk_failed", &format!("embedding request failed: {e}"));
            }
        };
        let (_, peer) = split_member(&member);
        let host = peer.unwrap_or(state.fleet.name()).to_string();
        if !hosts.contains(&host) { hosts.push(host) }
        if !models.contains(&model) { models.push(model) }
        let position = format!("{}/{}", chain.iter().position(|m| m == &member).unwrap() + 1, chain.len());
        if !positions.contains(&position) { positions.push(position) }
        chunks.push((offset, size, value));
    }
    match reassemble(chunks, asked) {
        Ok(answer) => {
            let mut response = Json(answer).into_response();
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
    use super::*;

    #[test]
    fn chunks_cover_every_input_and_favor_faster_members() {
        assert_eq!(chunk_sizes(8, &[1.0, 1.0]), vec![4, 4]);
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
        assert!(spread.accepts("role", "a", &json!({"sha256": "same"})));
        for _ in 0..2 { assert!(!spread.accepts("role", "b", &json!({"sha256": "different"}))); }
        assert_eq!(spread.warned.lock().unwrap().len(), 1);
        assert!(fingerprint(&json!({"models": [{"id": "a", "kind": "embedding", "fingerprint": {"sha256": null}}]}), "a", 0).is_none());
        let doc = json!({"models": [{"id": "a", "kind": "embedding", "fingerprint": {"model": "a", "sha256": "same"}}], "roles": [{"id": "role", "chain": ["a"]}]});
        assert_eq!(fingerprint(&doc, "role", 0), Some(json!({"sha256": "same"})));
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
        assert_eq!(result, ("b".into(), 7));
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
