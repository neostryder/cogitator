use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, EngineConfig, LedgerConfig};
use cogitator_core::keys::{KeyStore, Scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

struct Harness {
    base: String,
    infer: String,
    manage: String,
    client: reqwest::Client,
    dir: PathBuf,
    manager: std::sync::Arc<Manager>,
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn engine(id: &str, mb: u64, priority: u8, idle: u64) -> EngineConfig {
    EngineConfig {
        id: id.into(),
        command: env!("CARGO_BIN_EXE_fake_engine").into(),
        args: vec!["--port".into(), "${PORT}".into(), "--name".into(), id.into(), "--startup-delay-ms".into(), "150".into()],
        port: free_port(),
        memory_mb: mb,
        priority,
        idle_ttl_secs: idle,
        health_path: "/health".into(),
        startup_timeout_secs: 10,
    }
}

async fn start(tag: &str, engines: Vec<EngineConfig>) -> Harness {
    let dir = std::env::temp_dir().join(format!("cog-gw-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000 },
        engines,
    };
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let infer = store.create("test-infer", Scope::Infer).unwrap();
    let manage = store.create("test-manage", Scope::Manage).unwrap();

    let manager = Manager::new(&cfg);
    cogitator::manager::spawn_idle_sweeper(manager.clone());
    let state = gateway::app_state(manager.clone(), keys_path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, infer, manage, client: reqwest::Client::new(), dir, manager }
}

impl Harness {
    async fn chat(&self, model: &str, extra: Value) -> reqwest::Response {
        let mut body = json!({"model": model, "messages": [{"role": "user", "content": "hi"}]});
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.client
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(&self.infer)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn ledger(&self) -> Value {
        self.client
            .get(format!("{}/api/v1/ledger", self.base))
            .bearer_auth(&self.manage)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    fn state_of(ledger: &Value, id: &str) -> String {
        ledger["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn finish(self) {
        self.manager.shutdown().await;
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

#[tokio::test]
async fn auth_and_scopes() {
    let h = start("auth", vec![engine("a", 2000, 1, 600)]).await;
    let open = h.client.get(format!("{}/health", h.base)).send().await.unwrap();
    assert_eq!(open.status(), 200);

    let no_key = h.client.get(format!("{}/v1/models", h.base)).send().await.unwrap();
    assert_eq!(no_key.status(), 401);
    let bad = h.client.get(format!("{}/v1/models", h.base)).bearer_auth("cog_wrong").send().await.unwrap();
    assert_eq!(bad.status(), 401);
    let ok = h.client.get(format!("{}/v1/models", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    let body: Value = ok.json().await.unwrap();
    assert_eq!(body["data"][0]["id"], "a");
    assert_eq!(body["data"][0]["state"], "installed");

    let too_weak = h.client.get(format!("{}/api/v1/ledger", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(too_weak.status(), 403);
    h.finish().await;
}

#[tokio::test]
async fn loads_on_demand_and_streams() {
    let h = start("load", vec![engine("a", 2000, 1, 600)]).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "installed");

    let resp = h.chat("a", json!({})).await;
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["served_by"], "a");
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "ready");

    let streamed = h.chat("a", json!({"stream": true})).await;
    assert_eq!(streamed.status(), 200);
    assert!(streamed.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let text = streamed.text().await.unwrap();
    assert!(text.contains("one "), "{text}");
    assert!(text.contains("three"), "{text}");
    assert!(text.contains("[DONE]"), "{text}");
    h.finish().await;
}

#[tokio::test]
async fn unknown_and_missing_model() {
    let h = start("unknown", vec![engine("a", 2000, 1, 600)]).await;
    assert_eq!(h.chat("nope", json!({})).await.status(), 404);
    let no_model = h
        .client
        .post(format!("{}/v1/chat/completions", h.base))
        .bearer_auth(&h.infer)
        .json(&json!({"messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_model.status(), 400);
    h.finish().await;
}

#[tokio::test]
async fn evicts_idle_model_to_admit_another() {
    let h = start("evict", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    let l = h.ledger().await;
    assert_eq!(Harness::state_of(&l, "a"), "ready");

    assert_eq!(h.chat("b", json!({})).await.status(), 200);
    let l = h.ledger().await;
    assert_eq!(Harness::state_of(&l, "a"), "installed");
    assert_eq!(Harness::state_of(&l, "b"), "ready");

    // and back again: a reloads, b yields
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    let l = h.ledger().await;
    assert_eq!(Harness::state_of(&l, "b"), "installed");
    h.finish().await;
}

#[tokio::test]
async fn busy_model_is_not_evicted() {
    let h = std::sync::Arc::new(start("busy", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await);
    let h2 = h.clone();
    let long = tokio::spawn(async move { h2.chat("a", json!({"sleep_ms": 1500})).await.status() });
    tokio::time::sleep(Duration::from_millis(700)).await;

    let probe = h
        .client
        .get(format!("{}/v1/cogitator/load?model=a", h.base))
        .bearer_auth(&h.infer)
        .send()
        .await
        .unwrap();
    assert_eq!(probe.status(), 503, "busy model reports 503 on the load probe");

    let refused = h.chat("b", json!({})).await;
    assert_eq!(refused.status(), 503);
    assert_eq!(refused.headers()["retry-after"], "5");
    let body: Value = refused.json().await.unwrap();
    assert_eq!(body["error"]["code"], "no_capacity");

    assert_eq!(long.await.unwrap(), 200);
    let idle = h.client.get(format!("{}/v1/cogitator/load?model=a", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(idle.status(), 200);
    assert_eq!(h.chat("b", json!({})).await.status(), 200, "after the request ends, a can be evicted");
    let h = std::sync::Arc::try_unwrap(h).ok().unwrap();
    h.finish().await;
}

#[tokio::test]
async fn unloads_after_idle_ttl() {
    let h = start("idle", vec![engine("a", 2000, 1, 1)]).await;
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "ready");
    tokio::time::sleep(Duration::from_millis(3200)).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "installed");
    assert_eq!(h.chat("a", json!({})).await.status(), 200, "reloads on the next request");
    h.finish().await;
}

#[tokio::test]
async fn failing_engine_reports_unavailable_and_frees_memory() {
    let mut bad = engine("bad", 2000, 1, 600);
    bad.command = "definitely-not-a-real-binary".into();
    let h = start("fail", vec![bad]).await;
    let resp = h.chat("bad", json!({})).await;
    assert_eq!(resp.status(), 503);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["code"], "engine_unavailable");
    let l = h.ledger().await;
    assert_eq!(l["used_mb"], 0);
    h.finish().await;
}

#[tokio::test]
async fn manual_yield_frees_idle_models() {
    let h = start("yield", vec![engine("a", 2000, 1, 600), engine("b", 2000, 1, 600)]).await;
    h.chat("a", json!({})).await;
    h.chat("b", json!({})).await;
    assert_eq!(h.ledger().await["used_mb"], 4000);
    let r = h.client.post(format!("{}/api/v1/yield", h.base)).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(h.ledger().await["used_mb"], 0);
    h.finish().await;
}
