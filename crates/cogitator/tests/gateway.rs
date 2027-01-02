use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, EngineConfig, LedgerConfig, RoleConfig};
use cogitator_core::keys::{Class, KeyStore, Scope, ShareModel};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

struct Harness {
    base: String,
    infer: String,
    manage: String,
    low: String,
    interactive: String,
    client: reqwest::Client,
    dir: PathBuf,
    manager: std::sync::Arc<Manager>,
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn engine(id: &str, mb: u64, priority: u8, idle: u64) -> EngineConfig {
    engine_on_port(id, mb, priority, idle, free_port())
}

fn engine_on_port(id: &str, mb: u64, priority: u8, idle: u64, port: u16) -> EngineConfig {
    EngineConfig {
        id: id.into(),
        command: env!("CARGO_BIN_EXE_fake_engine").into(),
        args: vec!["--port".into(), "${PORT}".into(), "--name".into(), id.into(), "--startup-delay-ms".into(), "150".into()],
        port,
        memory_mb: mb,
        priority,
        idle_ttl_secs: idle,
        health_path: "/health".into(),
        startup_timeout_secs: 10,
        cwd: None,
        env: Default::default(),
        env_files: Vec::new(),
        resident: false,
        pinned: false,
        warm: false,
        serves: Vec::new(),
        backups: Vec::new(),
        upstream_model: None,
        passthrough: false,
        elastic: false,
        stays_up: false,
        status_path: None,
        stuck_busy_secs: None,
        body_defaults: Default::default(),
        rejects: Vec::new(),
        uses: Vec::new(),
        strengths: None,
        limits: None,
        gated: false,
    }
}

async fn start(tag: &str, engines: Vec<EngineConfig>) -> Harness {
    start_with(tag, engines, Vec::new()).await
}

fn role(name: &str, chain: &[&str]) -> RoleConfig {
    RoleConfig { name: name.into(), chain: chain.iter().map(|c| c.to_string()).collect(), degrade: Default::default(), spread: false, spread_timeout_secs: 120, trust_unhashed: false, body_defaults: Default::default() }
}

fn shared_model(id: &str, class: Class) -> ShareModel {
    ShareModel { id: id.into(), class }
}

async fn assert_error(resp: reqwest::Response, status: u16, code: &str) {
    assert_eq!(resp.status(), status);
    let value = resp.json::<Value>().await.unwrap();
    assert_eq!(value["error"]["code"], code);
}

#[tokio::test]
async fn media_edits_advertise_models_validate_inputs_and_return_downloads() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg: Config = toml::from_str("data_dir = 'unused'\n[sd]\ncommand = 'unused'\n[[sd.models]]\nname = 'editor'\nmemory_mb = 1000\nedit = true\nsteps = 8\nsigmas = [1.0, 0.5, 0.0]\nscheduler = 'discrete'\n[[sd.models]]\nname = 'creator'\nmemory_mb = 1000\n").unwrap();
    cfg.data_dir = dir.path().to_path_buf();
    cfg.add_sd_engines();
    cfg.engines = cfg.engines.into_iter().map(|e| {
        let mut fake = engine(&e.id, e.memory_mb, e.priority, e.idle_ttl_secs);
        fake.health_path = e.health_path;
        fake
    }).collect();
    cfg.validate().unwrap();
    let port = cfg.engines[0].port;
    let keys_path = dir.path().join("keys.json");
    let mut keys = KeyStore::open(&keys_path).unwrap();
    let key = keys.create("media-test", Scope::Infer).unwrap();
    let guest = keys.create_share("media-test", vec![shared_model("editor", Class::Low)]).unwrap();
    let other = keys.create_share("media-test", vec![shared_model("editor", Class::Normal)]).unwrap();
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager.clone(), keys_path).unwrap().without_share_request_notifications();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    let client = reqwest::Client::new();
    let models: Value = client.get(format!("{base}/api/v1/media/models?kind=image")).bearer_auth(&key).send().await.unwrap().json().await.unwrap();
    assert_eq!(models, json!({"models": [{"name": "editor", "kind": "image", "engine": "sd", "edit": true}, {"name": "creator", "kind": "image", "engine": "sd", "edit": false}]}));
    let models: Value = client.get(format!("{base}/api/v1/media/models?kind=video")).bearer_auth(&key).send().await.unwrap().json().await.unwrap();
    assert_eq!(models, json!({"models": []}));
    let models: Value = client.get(format!("{base}/api/v1/media/models")).bearer_auth(&guest).send().await.unwrap().json().await.unwrap();
    assert_eq!(models, json!({"models": [{"name": "editor", "kind": "image", "engine": "sd", "edit": true}]}));
    let path = format!("{base}/api/v1/media/jobs");
    let resp = client.post(&path).bearer_auth(&guest).json(&json!({"model": "creator", "prompt": "a fox"})).send().await.unwrap();
    assert_error(resp, 403, "model_not_shared").await;
    for (body, message) in [
        (json!({"task": "edit", "prompt": "x", "images": ["aGk="]}), "edit jobs need an image-edit model; pick one with \"model\""),
        (json!({"task": "edit", "prompt": "x", "model": "creator", "images": ["aGk="]}), "model creator cannot edit images"),
        (json!({"task": "edit", "prompt": "x", "model": "editor", "images": ["!".repeat(3 * 1024 * 1024)]}), "images[0] must be valid base64 or a base64 data URL"),
    ] {
        let response = client.post(&path).bearer_auth(&key).json(&body).send().await.unwrap();
        assert_eq!(response.status(), 400);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["error"]["code"], "invalid_request");
        assert_eq!(error["error"]["message"], message);
    }
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(768u32.to_be_bytes());
    png.extend(512u32.to_be_bytes());
    let image = base64::engine::general_purpose::STANDARD.encode(png);
    let response = client.post(&path).bearer_auth(&guest).json(&json!({"task": "edit", "prompt": "a fox", "model": "editor", "images": [format!("data:image/png;base64,{image}"), "aGk="], "seed": 7})).send().await.unwrap();
    assert_eq!(response.status(), 202);
    let location = response.headers()["location"].to_str().unwrap().to_string();
    let accepted: Value = response.json().await.unwrap();
    assert_eq!(accepted["task"], "edit");
    assert_eq!(accepted["state"], "queued");
    assert_eq!(accepted["inputs"], 2);
    assert!(accepted.get("images").is_none());
    let until = std::time::Instant::now() + Duration::from_secs(30);
    let done = loop {
        let job: Value = client.get(format!("{base}{location}")).bearer_auth(&guest).send().await.unwrap().json().await.unwrap();
        assert_ne!(job["state"], "failed", "{job}");
        if job["state"] == "done" { break job; }
        assert!(std::time::Instant::now() < until, "the edit job did not finish: {job}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(done["inputs"], 2);
    assert!(done.get("images").is_none());
    assert!(done.get("provenance").is_none());
    assert!(!dir.path().join("media/jobs").join(done["id"].as_str().unwrap()).exists());
    let sent: Value = client.get(format!("http://127.0.0.1:{port}/sdcpp/v1/last")).send().await.unwrap().json().await.unwrap();
    assert_eq!(sent["body"]["ref_images"], json!([image, "aGk="]));
    assert_eq!((sent["body"]["width"].as_u64(), sent["body"]["height"].as_u64()), (Some(768), Some(512)));
    assert_eq!(sent["body"]["sample_params"], json!({"sample_steps": 8, "custom_sigmas": [1.0, 0.5, 0.0], "scheduler": "discrete"}));
    let mine: Value = client.get(&path).bearer_auth(&guest).send().await.unwrap().json().await.unwrap();
    assert_eq!(mine["jobs"][0]["id"], done["id"]);
    for peer in [&key, &other] {
        let theirs: Value = client.get(&path).bearer_auth(peer).send().await.unwrap().json().await.unwrap();
        assert_eq!(theirs["jobs"], json!([]));
        let response = client.get(format!("{base}{location}")).bearer_auth(peer).send().await.unwrap();
        assert_error(response, 404, "job_not_found").await;
    }
    let canceled = client.post(format!("{base}{location}/cancel")).bearer_auth(&guest).send().await.unwrap();
    assert_eq!(canceled.status(), 200);
    let download = client.get(format!("{base}{}", done["files"][0]["url"].as_str().unwrap())).bearer_auth(&guest).send().await.unwrap();
    assert_eq!(download.status(), 200);
    assert_eq!(download.headers()["content-type"], "image/png");
    assert!(download.bytes().await.unwrap().starts_with(b"\x89PNG"));

    let gw = cogitator::client::Gateway::new(&base, &guest).unwrap();
    let created = cogitator::mcp::call(&gw, "cogitator_media_create", &json!({"model": "editor", "prompt": "a fox", "wait_secs": 15})).await.unwrap();
    assert_eq!(created["state"], "done");
    let collected = cogitator::mcp::call(&gw, "cogitator_media_job", &json!({"job_id": created["job_id"]})).await.unwrap();
    assert_eq!(collected["_images"][0]["mime"], "image/png");
    manager.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn media_similar_ranks_with_the_embed_role_and_validates_requests() {
    let h = start_with("similar-embed", vec![engine("vectors", 1000, 1, 600)], vec![role("embed-gemma2", &["vectors"])]).await;
    let path = format!("{}/api/v1/media/similar", h.base);
    let body = json!({"query": "portrait", "items": [{"id": "same", "text": "portrait"}, {"id": "near", "text": "portrait art"}, {"id": "far", "text": "zzz"}]});
    assert_eq!(h.client.post(&path).json(&body).send().await.unwrap().status(), 401);
    assert_eq!(h.client.post(&path).bearer_auth("invalid").json(&body).send().await.unwrap().status(), 401);
    for _ in 0..2 {
        let response = h.client.post(&path).bearer_auth(&h.infer).json(&body).send().await.unwrap();
        assert_eq!(response.status(), 200);
        let value: Value = response.json().await.unwrap();
        assert_eq!(value["available"], true);
        let scores = &value["scores"];
        assert_eq!(scores["same"], 1.0);
        assert!(scores["same"].as_f64().unwrap() > scores["near"].as_f64().unwrap());
        assert!(scores["near"].as_f64().unwrap() > scores["far"].as_f64().unwrap());
        assert_eq!(scores["far"], 0.0);
    }
    for invalid in [json!({}), json!({"query": "", "items": []}), json!({"query": "q".repeat(201), "items": [{"id": "a", "text": "a"}]}), json!({"query": "q", "items": vec![json!({"id": "a", "text": "a"}); 201]}), json!({"query": "q", "items": [{"id": "a", "text": "x".repeat(801)}]}), json!({"query": 1, "items": []})] {
        let response = h.client.post(&path).bearer_auth(&h.infer).json(&invalid).send().await.unwrap();
        assert_eq!(response.status(), 400);
        let error: Value = response.json().await.unwrap();
        assert!(error["error"]["message"].is_string());
        assert!(error["error"]["code"].is_string());
    }
    let malformed = h.client.post(&path).bearer_auth(&h.infer).header("content-type", "application/json").body("{").send().await.unwrap();
    assert_eq!(malformed.status(), 400);
    let asset = h.client.get(format!("{}/ui/search-table.js", h.base)).send().await.unwrap();
    assert_eq!(asset.status(), 200);
    assert!(asset.text().await.unwrap().contains("export class CabSearchTable"));
    h.manager.shutdown().await;
}

#[tokio::test]
async fn media_similar_reports_unreachable_embeddings_without_an_error() {
    let mut broken = engine("unreachable", 1000, 1, 600);
    broken.command = "./missing-embedding-engine".into();
    let h = start_with("similar-unreachable", vec![broken], vec![role("embed-gemma2", &["unreachable"])]).await;
    let response = h.client.post(format!("{}/api/v1/media/similar", h.base)).bearer_auth(&h.infer).json(&json!({"query": "portrait", "items": [{"id": "a", "text": "portrait"}]})).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.json::<Value>().await.unwrap(), json!({"available": false, "scores": {}}));
}

async fn start_with(tag: &str, engines: Vec<EngineConfig>, roles: Vec<RoleConfig>) -> Harness {
    start_full(tag, engines, roles, Default::default()).await
}

async fn start_full(
    tag: &str,
    engines: Vec<EngineConfig>,
    roles: Vec<RoleConfig>,
    register: std::collections::HashMap<String, cogitator_core::config::RegisterTemplate>,
) -> Harness {
    start_node(tag, "test", engines, roles, register, Vec::new()).await
}

/// One machine of a fleet: its own name, engines, roles and peers, listening on a free port.
async fn start_node(
    tag: &str,
    name: &str,
    engines: Vec<EngineConfig>,
    roles: Vec<RoleConfig>,
    register: std::collections::HashMap<String, cogitator_core::config::RegisterTemplate>,
    peers: Vec<cogitator_core::config::PeerConfig>,
) -> Harness {
    start_node_gated(tag, name, engines, roles, register, peers, None).await
}

async fn start_node_gated(
    tag: &str,
    name: &str,
    engines: Vec<EngineConfig>,
    roles: Vec<RoleConfig>,
    register: std::collections::HashMap<String, cogitator_core::config::RegisterTemplate>,
    peers: Vec<cogitator_core::config::PeerConfig>,
    gate: Option<std::sync::Arc<cogitator::gate::Gate>>,
) -> Harness {
    let dir = std::env::temp_dir().join(format!("cog-gw-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some(name.into()),
        peers,
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000, preempt_drain_secs: 1, cap_percent: None, warm: Vec::new() },
        engines,
        roles,
        register,
        register_port_base: free_port(),
        gate: None,
        media: None,
        sd: None,
        access: None,
        lease: Default::default(),
        sharing: Default::default(),
    };
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let infer = store.create("test-infer", Scope::Infer).unwrap();
    let manage = store.create("test-manage", Scope::Manage).unwrap();
    let low = store.create_with_class("test-low", Scope::Infer, Class::Low).unwrap();
    let interactive = store.create_with_class("test-person", Scope::Manage, Class::Interactive).unwrap();

    assert!(gate.as_ref().is_none_or(|gate| !gate.config().notify));
    let manager = Manager::with_gate(&cfg, gate);
    cogitator::manager::spawn_idle_sweeper(manager.clone());
    cogitator::manager::spawn_resident_watchdog(manager.clone());
    cogitator::manager::spawn_warm_keeper(manager.clone());
    cogitator::manager::spawn_lease_keeper(manager.clone());
    cogitator::manager::spawn_gate_watch(manager.clone());
    let installs = cogitator::installs::InstallQueue::open(dir.clone(), "http://127.0.0.1:9".into());
    let fleet = std::sync::Arc::new(cogitator::fleet::Fleet::from_config(&cfg).unwrap());
    fleet.spawn_poller();
    let state = gateway::app_state(manager.clone(), keys_path).unwrap().without_share_request_notifications().with_installs(installs).with_fleet(fleet);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = state.with_listen(&listener.local_addr().unwrap().to_string());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, infer, manage, low, interactive, client: reqwest::Client::new(), dir, manager }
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

    async fn chat_as(&self, key: &str, model: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(key)
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}))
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
async fn profile_routes_require_auth_and_return_queued_or_cached_profiles() {
    let h = start("profiles", Vec::new()).await;
    let url = format!("{}/api/v1/media/profile", h.base);
    let refresh = format!("{}/api/v1/media/profile/refresh", h.base);
    assert_eq!(h.client.get(format!("{url}?id=variant-1")).send().await.unwrap().status(), 401);
    assert_eq!(h.client.post(&refresh).json(&json!({})).send().await.unwrap().status(), 401);
    assert_eq!(h.client.get(&url).bearer_auth(&h.infer).send().await.unwrap().status(), 400);
    let queued = h.client.get(format!("{url}?id=variant-1")).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(queued.status(), 202);
    assert_eq!(queued.json::<Value>().await.unwrap()["state"], "queued");
    let input = json!({
        "id": "variant-1", "source_revision": "revision-1", "card_text": "", "card_access": "gated",
        "stated": {"identity": {"name": "Example variant"}, "popularity": {"downloads": 12}},
        "computed": {"fit": {"size_on_disk_bytes": 2048}}
    });
    let submitted = h.client.post(&refresh).bearer_auth(&h.infer).json(&input).send().await.unwrap();
    assert_eq!(submitted.status(), 202);
    let profile = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = h.client.get(format!("{url}?id=variant-1")).bearer_auth(&h.infer).send().await.unwrap();
            if response.status() == 200 { break response.json::<Value>().await.unwrap(); }
            assert_eq!(response.status(), 202);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.unwrap();
    assert_eq!(profile["identity"]["name"], json!({"value": "Example variant", "source": "stated"}));
    assert_eq!(profile["fit"]["size_on_disk_bytes"], json!({"value": 2048, "source": "computed"}));
    assert!(profile["missing_reason"].as_str().unwrap().contains("gated"));
    h.finish().await;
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
async fn share_keys_default_to_denied_and_require_a_shared_model() {
    let h = start_with("share-routes", vec![engine("private", 1000, 1, 600)], vec![role("guest-chat", &["private"])]).await;
    let mut keys = KeyStore::open(&h.dir.join("keys.json")).unwrap();
    let guest = keys.create_share("guest", vec![shared_model("guest-chat", Class::Normal)]).unwrap();
    let revoked = keys.create_share("revoked", vec![shared_model("guest-chat", Class::Low)]).unwrap();
    let revoked_id = keys.verify(&revoked).unwrap().id.clone();
    keys.revoke(&revoked_id).unwrap();
    let get = |path: &str, key: &str| h.client.get(format!("{}{path}", h.base)).bearer_auth(key);
    for key in ["cog_unknown", &revoked] {
        assert_error(get("/v1/models", key).send().await.unwrap(), 401, "invalid_key").await;
    }
    for path in [
        "/api/v1/ledger", "/api/v1/hosts", "/api/v1/shares", "/api/v1/media/trending",
        "/api/v1/browse/search", "/api/v1/media/models/preview", "/v1/anything", "/v1/cogitator/app/private/whoami",
        "/app/anything", "/", "/ui/", "/favicon.ico", "/health", "/api/v1/whoami",
    ] {
        assert_error(get(path, &guest).send().await.unwrap(), 403, "insufficient_scope").await;
    }
    let post = |path: &str| h.client.post(format!("{}{path}", h.base)).bearer_auth(&guest);
    assert_error(post("/v1/cogitator/read").json(&json!({"model": "guest-chat"})).send().await.unwrap(), 403, "insufficient_scope").await;
    assert_error(get("/v1/chat/completions", &guest).send().await.unwrap(), 403, "insufficient_scope").await;
    assert_eq!(get("/api/v1/media/tasks", &guest).send().await.unwrap().status(), 200);

    for path in ["/v1/chat/completions", "/v1/embeddings", "/v1/audio/speech", "/v1/images/generations", "/api/v1/media/jobs"] {
        for body in [json!({"model": "private"}), json!({})] {
            let resp = post(path).json(&body).send().await.unwrap();
            assert_error(resp, 403, "model_not_shared").await;
        }
    }
    for body in [r#"{"model":"private","model":"guest-chat"}"#, r#"["guest-chat"]"#] {
        let resp = post("/v1/chat/completions").header("content-type", "application/json").body(body).send().await.unwrap();
        assert_error(resp, 403, "model_not_shared").await;
    }
    let accepted = h.chat_as(&guest, "guest-chat").await;
    assert_eq!(accepted.status(), 200);
    assert_eq!(accepted.headers()["x-cogitator-model"], "private");
    let resp = post("/v1/embeddings").json(&json!({"model": "guest-chat", "input": "hello"})).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_error(post("/api/v1/media/jobs").send().await.unwrap(), 403, "model_not_shared").await;
    for path in ["/v1/audio/speech", "/v1/images/generations"] {
        let resp = post(path).json(&json!({"model": "guest-chat"})).send().await.unwrap();
        assert_eq!(resp.status(), 404);
        assert_eq!(resp.headers()["x-cogitator-model"], "private");
    }
    h.finish().await;
}

#[tokio::test]
async fn share_transcriptions_require_one_model_form_field() {
    let h = start_with("share-audio", vec![engine("asr", 1000, 1, 600)], vec![role("listen", &["asr"])]).await;
    let guest = KeyStore::open(&h.dir.join("keys.json")).unwrap().create_share("guest", vec![shared_model("listen", Class::Low)]).unwrap();
    for (models, allowed) in [(&["listen"][..], true), (&["asr"][..], false), (&[][..], false), (&["listen", "asr"][..], false)] {
        let mut form = reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::text("RIFFfakeaudio").file_name("a.wav"));
        for model in models {
            form = form.text("model", *model);
        }
        let resp = h.client.post(format!("{}/v1/audio/transcriptions", h.base)).bearer_auth(&guest).multipart(form).send().await.unwrap();
        if allowed {
            assert_eq!(resp.status(), 200);
            assert_eq!(resp.json::<Value>().await.unwrap()["text"], "hello from audio");
        } else {
            assert_error(resp, 403, "model_not_shared").await;
        }
    }
    h.finish().await;
}

#[tokio::test]
async fn share_discovery_omits_other_models_and_fleet_metadata() {
    let far = node("share-far", "private-peer", vec![engine("remote", 2000, 1, 600)], vec![], vec![]).await;
    let h = node(
        "share-near", "private-node",
        vec![engine("shared", 1000, 1, 600), engine("private", 1000, 1, 600)],
        vec![role("guest", &["remote@private-peer", "shared"]), role("private-role", &["private"])],
        vec![peer_of("private-peer", &far)],
    ).await;
    wait_for_peer_models(&h, "remote@private-peer").await;
    let guest = KeyStore::open(&h.dir.join("keys.json")).unwrap().create_share("guest", vec![
        shared_model("shared", Class::Low), shared_model("guest", Class::Normal),
    ]).unwrap();
    let get = |path: &str| h.client.get(format!("{}{path}", h.base)).bearer_auth(&guest);
    let list: Value = get("/v1/models").send().await.unwrap().json().await.unwrap();
    assert_eq!(list["data"].as_array().unwrap().len(), 2);
    assert!(list["data"].as_array().unwrap().iter().any(|m| m["id"] == "shared"));
    assert!(list["data"].as_array().unwrap().iter().any(|m| m["id"] == "guest" && m["role"] == true));
    let capabilities: Value = get("/v1/cogitator/capabilities").send().await.unwrap().json().await.unwrap();
    assert_eq!(capabilities["models"].as_array().unwrap().len(), 1);
    assert_eq!(capabilities["models"][0]["id"], "shared");
    assert!(capabilities["models"][0]["settings"][0]["tooltip"].is_string());
    assert_eq!(capabilities["roles"], json!([{"id": "guest"}]));
    assert_eq!(capabilities["media"], json!([]));
    let served = h.chat_as(&guest, "guest").await;
    assert_eq!(served.status(), 200);
    assert_eq!(served.headers()["x-cogitator-host"], "private-peer");
    for doc in [list, capabilities] {
        let text = doc.to_string();
        for private in [&far.base, far.base.trim_start_matches("http://"), "private-peer", "private-node", "private-role", "remote", "memory_mb", r#""hosts""#, r#""chain""#] {
            assert!(!text.contains(private), "discovery exposed {private}");
        }
    }
    h.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn share_classes_control_eviction_and_ignore_hand_edited_interactive_entries() {
    let h = start_with(
        "share-class",
        vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)],
        vec![role("low-b", &["b"]), role("normal-b", &["b"]), role("disabled", &["b"])],
    ).await;
    let path = h.dir.join("keys.json");
    let mut store = KeyStore::open(&path).unwrap();
    let guest = store.create_share("guest", vec![
        shared_model("low-b", Class::Low), shared_model("normal-b", Class::Normal), shared_model("disabled", Class::Low),
    ]).unwrap();
    let id = store.share_id("guest").unwrap();
    let mut records: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let record = records["keys"].as_array_mut().unwrap().iter_mut().find(|r| r["id"] == id).unwrap();
    record["class"] = json!("interactive");
    records["people"][id]["grants"][2]["class"] = json!("interactive");
    std::fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();

    let chat = |model: &str, class: &str| {
        h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(&guest)
            .header("x-cogitator-class", class).json(&json!({"model": model, "messages": []}))
    };
    assert_error(chat("disabled", "low").send().await.unwrap(), 403, "model_not_shared").await;
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    assert_error(chat("low-b", "normal").send().await.unwrap(), 503, "deferred").await;
    assert_error(chat("normal-b", "low").send().await.unwrap(), 503, "deferred").await;
    let hold = h.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    assert_error(chat("normal-b", "interactive").send().await.unwrap(), 503, "no_capacity").await;
    assert!(h.manager.is_loaded("a"));
    drop(hold);
    assert_eq!(chat("normal-b", "interactive").send().await.unwrap().status(), 200);
    assert!(!h.manager.is_loaded("a"));
    h.finish().await;
}

#[tokio::test]
async fn the_catalog_lists_each_engine_with_what_it_is_for_and_each_role_with_its_chain() {
    let mut a = engine("a", 2000, 1, 600);
    a.uses = vec!["summarize".into(), "extract".into()];
    a.strengths = Some("Fast on short documents.".into());
    a.limits = Some("Weak past 8k tokens.".into());
    let mut b = engine("b", 1000, 1, 600);
    b.args.push("--embedding".into());
    let h = start_with("catalog", vec![a, b, engine("c", 1000, 1, 600)], vec![role("summarize", &["a", "c"])]).await;

    let no_key = h.client.get(format!("{}/api/v1/catalog", h.base)).send().await.unwrap();
    assert_eq!(no_key.status(), 401);
    let weak = h.client.get(format!("{}/api/v1/catalog", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(weak.status(), 403, "the catalog needs a manage key");

    let ok = h.client.get(format!("{}/api/v1/catalog", h.base)).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    let doc: Value = ok.json().await.unwrap();
    let engines = doc["engines"].as_array().unwrap();
    let get = |id: &str| engines.iter().find(|e| e["id"] == id).unwrap().clone();
    assert_eq!(get("a")["uses"], serde_json::json!(["summarize", "extract"]));
    assert_eq!(get("a")["uses_declared"], true);
    assert_eq!(get("a")["strengths"], "Fast on short documents.");
    assert_eq!(get("a")["limits"], "Weak past 8k tokens.");
    assert_eq!(get("b")["uses"], serde_json::json!(["embed"]), "an embedding engine defaults to embed");
    assert_eq!(get("b")["uses_declared"], false);
    assert_eq!(get("c")["uses"], serde_json::json!(["chat"]));
    assert!(get("c")["strengths"].is_null());
    assert_eq!(doc["roles"][0]["id"], "summarize");
    assert_eq!(doc["roles"][0]["chain"], serde_json::json!(["a", "c"]));
    h.finish().await;
}

#[tokio::test]
async fn a_served_model_shows_when_it_last_served_and_retention_needs_a_manage_key() {
    let h = start("retention", vec![engine("a", 2000, 1, 600), engine("b", 2000, 1, 600)]).await;
    let before = h.ledger().await;
    let model = |ledger: &Value, id: &str| ledger["models"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
    assert!(model(&before, "a")["last_served"].is_null(), "nothing has been served yet");

    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    let after = h.ledger().await;
    assert!(model(&after, "a")["last_served"].as_u64().unwrap() > 1_700_000_000, "a request stamps the time");
    assert!(model(&after, "b")["last_served"].is_null(), "an untouched model stays unstamped");

    let url = format!("{}/api/v1/retention", h.base);
    assert_eq!(h.client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(h.client.get(&url).bearer_auth(&h.infer).send().await.unwrap().status(), 403);
    let ok = h.client.get(&url).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    let doc: Value = ok.json().await.unwrap();
    assert_eq!((doc["days"].as_u64(), doc["examined"].as_u64()), (Some(30), Some(0)), "no downloads recorded, so nothing to ask about");
    assert_eq!(doc["candidates"], json!([]));
    let bad = h.client.get(format!("{url}?days=0")).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(bad.status(), 400);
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
async fn the_activity_record_says_who_asked_and_which_request_woke_the_model() {
    let h = start("activity", vec![engine("a", 2000, 1, 600)]).await;
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    assert_eq!(h.chat("nope", json!({})).await.status(), 404);
    assert_eq!(h.chat_as(&h.low, "a").await.status(), 200);

    let doc: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(doc["total"], 4);
    let callers = doc["callers"].as_array().unwrap();
    let infer = callers.iter().find(|c| c["name"] == "test-infer").unwrap();
    assert_eq!((infer["total"].as_u64(), infer["woke"].as_u64(), infer["errors"].as_u64()), (Some(3), Some(1), Some(1)));
    let low = callers.iter().find(|c| c["name"] == "test-low").unwrap();
    assert_eq!((low["total"].as_u64(), low["low"].as_u64(), low["woke"].as_u64()), (Some(1), Some(1), Some(0)));

    let wakes = doc["wakes"].as_array().unwrap();
    assert_eq!(wakes.len(), 1, "only the first request started the engine");
    assert_eq!(wakes[0]["caller"], "test-infer");
    assert_eq!(wakes[0]["model"], "a");
    let refused = doc["recent"].as_array().unwrap().iter().find(|e| e["asked"] == "nope").unwrap();
    assert_eq!((refused["status"].as_u64(), refused["error"].as_str()), (Some(404), Some("model_not_found")));

    let weak = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(weak.status(), 403, "the record is for the owner");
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
async fn interactive_preempts_automated_work_and_reloads_only_on_demand() {
    let h = start("preempt", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    let long = slow_chat(&h, &h.infer, "a", 5000);
    wait_for_model(&h, "a", false, 1).await;
    let newcomer = slow_chat(&h, &h.interactive, "b", 0);
    wait_for_model(&h, "a", true, 1).await;
    let refused = h.chat("a", json!({})).await;
    assert_preempted(refused).await;
    assert_preempted(long.await.unwrap()).await;
    assert_eq!(newcomer.await.unwrap().status(), 200);
    assert!(!h.manager.is_loaded("a"));
    assert_eq!(h.manager.unload("b").await, cogitator::manager::Unload::Done);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!h.manager.is_loaded("a"), "the victim stays unloaded after the newcomer leaves");
    assert_eq!(h.chat("a", json!({})).await.status(), 200);
    h.finish().await;
}

fn slow_chat(h: &Harness, key: &str, model: &str, sleep_ms: u64) -> tokio::task::JoinHandle<reqwest::Response> {
    let request = h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(key).json(&json!({"model": model, "messages": [], "sleep_ms": sleep_ms}));
    tokio::spawn(async move { request.send().await.unwrap() })
}

async fn wait_for_model(h: &Harness, id: &str, draining: bool, in_flight: u32) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if h.manager.loaded_entries().iter().any(|m| m.id == id && m.draining == draining && m.in_flight == in_flight) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap_or_else(|_| panic!("model {id} did not reach draining={draining}, in_flight={in_flight}"));
}

async fn assert_preempted(resp: reqwest::Response) {
    assert_eq!(resp.status(), 503);
    assert_eq!(resp.headers()["x-cogitator-retry"], "elsewhere");
    assert_eq!(resp.headers()["retry-after"], "1");
    assert_eq!(resp.json::<Value>().await.unwrap()["error"]["code"], "preempted");
}

#[tokio::test]
async fn interactive_drain_ends_early_when_automated_work_finishes() {
    let h = start("preempt-finish", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    let lease = h.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    let newcomer = slow_chat(&h, &h.interactive, "b", 0);
    wait_for_model(&h, "a", true, 1).await;
    let began = std::time::Instant::now();
    drop(lease);
    assert_eq!(newcomer.await.unwrap().status(), 200);
    assert!(began.elapsed() < Duration::from_secs(1), "the load does not wait out the full drain");
    h.finish().await;
}

#[tokio::test]
async fn interactive_leases_and_resident_engines_are_protected() {
    let h = start("preempt-protected", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    let automated = h.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    let interactive = h.manager.ensure_loaded("a", Class::Interactive).await.unwrap();
    assert_eq!(h.chat_as(&h.interactive, "b").await.status(), 503);
    assert!(!h.manager.view().models.iter().find(|m| m.id == "a").unwrap().draining);
    drop((automated, interactive));
    h.finish().await;
    let h = start("preempt-resident", vec![service("guard", 4000), engine("b", 4000, 0, 600)]).await;
    let lease = h.manager.ensure_loaded("guard", Class::Normal).await.unwrap();
    assert_eq!(h.chat_as(&h.interactive, "b").await.status(), 503);
    drop(lease);
    assert_eq!(h.chat_as(&h.interactive, "b").await.status(), 503);
    h.finish().await;
}

#[tokio::test]
async fn normal_and_low_keys_cannot_raise_their_class_with_a_header() {
    let h = start("preempt-header", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    let lease = h.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    for key in [&h.infer, &h.low] {
        let resp = h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(key).header("x-cogitator-class", "interactive").json(&json!({"model": "b", "messages": []})).send().await.unwrap();
        assert_eq!(resp.status(), 503);
        assert_eq!(resp.json::<Value>().await.unwrap()["error"]["code"], "no_capacity");
    }
    let lowered = h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(&h.interactive).header("x-cogitator-class", "low").json(&json!({"model": "b", "messages": []})).send().await.unwrap();
    assert_eq!(lowered.status(), 503);
    let lowered = h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(&h.interactive).header("x-cogitator-class", "normal").json(&json!({"model": "b", "messages": []})).send().await.unwrap();
    assert_eq!(lowered.status(), 503, "a normal request cannot use an interactive peer key to preempt work");
    assert!(h.manager.is_loaded("a"));
    drop(lease);
    h.finish().await;
}

#[tokio::test]
async fn preempted_and_draining_candidates_fall_through_a_role_chain() {
    let (gate, dial) = pressure_gate(pressure_config());
    let started = Arc::new(Notify::new());
    let engines =
        vec![preemption_engine("a", 4000, Some(started.clone())).await, preemption_engine("b", 4000, None).await, preemption_engine("c", 0, None).await];
    let h = start_node_gated("preempt-chain", "test", engines, vec![role("work", &["a", "c"])], Default::default(), vec![], Some(gate)).await;
    drop(h.manager.ensure_loaded("c", Class::Normal).await.unwrap());
    let retried = preempt_role_request(&h, &started).await;
    assert_eq!(retried.status(), 200);
    assert_eq!(retried.headers()["x-cogitator-model"], "c");
    let fresh = chat_while_primary_drains(&h, &dial).await;
    assert_eq!(fresh.status(), 200);
    assert_eq!(fresh.headers()["x-cogitator-model"], "c");
    h.finish().await;
}

async fn preemption_engine(id: &str, mb: u64, started: Option<Arc<Notify>>) -> EngineConfig {
    use axum::{
        Router,
        http::StatusCode,
        routing::post,
    };

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            if let Some(started) = started {
                started.notify_one();
                std::future::pending::<()>().await;
            }
            StatusCode::OK
        }),
    );
    bound_engine(id, mb, app).await
}

async fn bound_engine(id: &str, mb: u64, app: axum::Router) -> EngineConfig {
    // Keeping the listener open prevents another socket from taking the fixture's port before startup.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = engine_on_port(id, mb, 1, 600, listener.local_addr().unwrap().port());
    config.args = vec!["--port".into(), "0".into()];
    let app = app.route("/health", axum::routing::get(|| async { axum::http::StatusCode::OK }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    config
}

async fn preempt_role_request(h: &Harness, started: &Notify) -> reqwest::Response {
    drop(h.manager.ensure_loaded("a", Class::Normal).await.unwrap());
    let running = slow_chat(h, &h.infer, "work", 0);
    tokio::time::timeout(Duration::from_secs(30), started.notified()).await.expect("the primary must receive the original request");
    let (newcomer, retried) = tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(h.chat_as(&h.interactive, "b"), running) })
        .await
        .expect("interactive admission and its preempted request must finish");
    assert_eq!(newcomer.status(), 200);
    newcomer.bytes().await.unwrap();
    retried.unwrap()
}

async fn chat_while_primary_drains(h: &Harness, dial: &std::sync::Mutex<cogitator::gate::Sample>) -> reqwest::Response {
    // Pressure keeps the drain open until this lease drops, so the chat can enter at any time.
    let primary = h.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    dial.lock().unwrap().vram_free_mb = Some(2000);
    wait_for_model(h, "a", true, 1).await;
    let fresh = tokio::time::timeout(Duration::from_secs(30), h.chat("work", json!({}))).await.expect("the fallback must answer while the primary drains");
    drop(primary);
    fresh
}

#[tokio::test]
async fn an_old_lease_cannot_decrement_a_reloaded_engine() {
    let h = start("preempt-generation", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    let old = h.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    let b = h.manager.ensure_loaded("b", Class::Interactive).await.unwrap();
    assert!(old.is_preempted());
    drop(b);
    let new = h.manager.ensure_loaded("a", Class::Interactive).await.unwrap();
    drop(old);
    wait_for_model(&h, "a", false, 1).await;
    assert!(!new.is_preempted());
    assert_eq!(h.chat_as(&h.interactive, "b").await.status(), 503);
    drop(new);
    h.finish().await;
}

#[tokio::test]
async fn a_preempted_stream_ends_without_a_body_error() {
    let h = start("preempt-stream", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    let stream = h.chat("a", json!({"stream": true, "stream_delay_ms": 1000})).await;
    assert_eq!(stream.status(), 200);
    let newcomer = slow_chat(&h, &h.interactive, "b", 0);
    assert_eq!(newcomer.await.unwrap().status(), 200);
    let body = stream.text().await.unwrap();
    assert!(!body.contains("[DONE]"));
    h.finish().await;
}

#[tokio::test]
async fn preempted_work_fails_over_to_a_peer_copy() {
    let far = node("preempt-peer-far", "far", vec![preemption_engine("a", 4000, None).await], vec![], vec![]).await;
    drop(far.manager.ensure_loaded("a", Class::Normal).await.unwrap());
    let (gate, dial) = pressure_gate(pressure_config());
    let started = Arc::new(Notify::new());
    let engines = vec![preemption_engine("a", 4000, Some(started.clone())).await, preemption_engine("b", 4000, None).await];
    let near =
        start_node_gated("preempt-peer-near", "near", engines, vec![role("work", &["a", "a@far"])], Default::default(), vec![peer_of("far", &far)], Some(gate))
            .await;
    let retried = preempt_role_request(&near, &started).await;
    assert_eq!(retried.status(), 200);
    assert_eq!(retried.headers()["x-cogitator-host"], "far");
    let fresh = chat_while_primary_drains(&near, &dial).await;
    assert_eq!(fresh.status(), 200);
    assert_eq!(fresh.headers()["x-cogitator-host"], "far");
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn fleet_interactive_class_requires_an_interactive_peer_key() {
    let far = node("preempt-fleet-far", "far", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)], vec![], vec![]).await;
    let mut peer = peer_of("far", &far);
    let normal = node("preempt-fleet-normal", "near", vec![], vec![], vec![peer.clone()]).await;
    let lease = far.manager.ensure_loaded("a", Class::Normal).await.unwrap();
    assert_eq!(normal.chat_as(&normal.interactive, "b@far").await.status(), 503);
    assert!(!lease.is_preempted());
    peer.key = Some(far.interactive.clone());
    let interactive = node("preempt-fleet-interactive", "near", vec![], vec![], vec![peer]).await;
    assert_eq!(interactive.chat("b@far", json!({})).await.status(), 503, "normal work keeps its class through an interactive peer key");
    assert!(!lease.is_preempted());
    assert_eq!(interactive.chat_as(&interactive.interactive, "b@far").await.status(), 200);
    assert!(lease.is_preempted());
    drop(lease);
    normal.finish().await;
    interactive.finish().await;
    far.finish().await;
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

#[tokio::test]
async fn a_low_key_never_evicts_but_a_normal_key_does() {
    let h = start("low", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)]).await;
    assert_eq!(h.chat("a", json!({})).await.status(), 200);

    let probe = h.client.get(format!("{}/v1/cogitator/load?model=b", h.base)).bearer_auth(&h.low).send().await.unwrap();
    assert_eq!(probe.status(), 503, "a low key sees b as unavailable while a holds the memory");
    let normal = h.client.get(format!("{}/v1/cogitator/load?model=b", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(normal.status(), 200);
    assert_eq!(normal.json::<Value>().await.unwrap()["state"], "loadable");

    let deferred = h.chat_as(&h.low, "b").await;
    assert_eq!(deferred.status(), 503);
    assert_eq!(deferred.headers()["retry-after"], "5");
    let body: Value = deferred.json().await.unwrap();
    assert_eq!(body["error"]["code"], "deferred");
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "ready", "a was left alone");

    assert_eq!(h.chat_as(&h.low, "a").await.status(), 200, "a low key may use what is already loaded");
    assert_eq!(h.chat("b", json!({})).await.status(), 200, "a normal key evicts the idle a");
    assert_eq!(h.chat_as(&h.low, "a").await.status(), 503, "and now the low key waits for a");
    h.finish().await;
}

#[tokio::test]
async fn a_role_serves_from_its_first_workable_model_and_says_which() {
    let h = start_with(
        "role",
        vec![engine("big", 5000, 1, 600), engine("small", 3000, 1, 600)],
        vec![role("describe", &["big", "small"])],
    )
    .await;
    let first = h.chat("describe", json!({})).await;
    assert_eq!(first.status(), 200);
    assert_eq!(first.headers()["x-cogitator-model"], "big");
    let models: Value = h.client.get(format!("{}/v1/models", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert!(models["data"].as_array().unwrap().iter().any(|m| m["id"] == "describe" && m["role"] == true));
    h.finish().await;

    let mut broken = engine("big", 5000, 1, 600);
    broken.command = "definitely-not-a-real-binary".into();
    let h = start_with("rolefail", vec![broken, engine("small", 3000, 1, 600)], vec![role("describe", &["big", "small"])]).await;
    let second = h.chat("describe", json!({})).await;
    assert_eq!(second.status(), 200, "falls back to the next model in the chain");
    assert_eq!(second.headers()["x-cogitator-model"], "small");
    h.finish().await;
}

#[tokio::test]
async fn a_crashed_engine_is_freed_and_the_role_falls_back() {
    let mut flaky = engine("big", 5000, 1, 600);
    flaky.args.push("--crash-on-chat".into());
    let h = start_with("crash", vec![flaky, engine("small", 1000, 1, 600)], vec![role("describe", &["big", "small"])]).await;
    let r = h.chat("describe", json!({})).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-model"], "small", "the chain moved on after big died");
    let l = h.ledger().await;
    assert_eq!(Harness::state_of(&l, "big"), "installed", "the dead engine no longer holds memory");
    assert_eq!(l["used_mb"], 1000);

    let direct = h.chat("big", json!({})).await;
    assert_eq!(direct.status(), 502, "asking for the broken model alone reports the failure");
    h.finish().await;
}

#[tokio::test]
async fn a_low_key_on_a_role_falls_back_to_what_is_already_loaded() {
    let h = start_with(
        "lowrole",
        vec![engine("big", 5000, 1, 600), engine("small", 3000, 1, 600)],
        vec![role("describe", &["big", "small"])],
    )
    .await;
    let h = std::sync::Arc::new(h);
    // 5000 and 3000 together exceed the 7000 budget, so big can only load by evicting small
    assert_eq!(h.chat("small", json!({})).await.status(), 200);
    let low = h.chat_as(&h.low, "describe").await;
    assert_eq!(low.status(), 200);
    assert_eq!(low.headers()["x-cogitator-model"], "small", "big would have evicted small, so the low key takes small");
    let h = std::sync::Arc::try_unwrap(h).ok().unwrap();
    h.finish().await;
}

#[tokio::test]
async fn discovery_is_served_and_names_models_and_roles() {
    let h = start_with("disc", vec![engine("a", 2000, 1, 600)], vec![role("describe", &["a"])]).await;
    let doc: Value = h.client.get(format!("{}/v1/cogitator/discovery", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert_eq!(doc["schema"], 1);
    assert_eq!(doc["gateway"], h.base);
    assert_eq!(doc["openai_base"], format!("{}/v1", h.base));
    assert_eq!(doc["models"][0]["id"], "a");
    assert_eq!(doc["roles"][0]["name"], "describe");
    assert!(doc["busy_probe"].as_str().unwrap().contains("{model}"));

    let file = cogitator::discovery::path(&h.dir);
    cogitator::discovery::write(&h.dir, &doc).unwrap();
    let read: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(read, doc);
    h.finish().await;
}

#[tokio::test]
async fn audio_uploads_route_by_the_model_in_the_form() {
    let h = start_with("audio", vec![engine("whisper", 1500, 1, 600)], vec![role("listen", &["whisper"])]).await;
    let boundary = "XBOUNDARYX";
    let part = |disposition: &str, content: &str| format!("--{boundary}\r\n{disposition}\r\n\r\n{content}\r\n");
    let body = format!(
        "{}{}--{boundary}--\r\n",
        part("Content-Disposition: form-data; name=\"file\"; filename=\"a.wav\"", "RIFFfakeaudio"),
        part("Content-Disposition: form-data; name=\"model\"", "listen"),
    );
    let resp = h
        .client
        .post(format!("{}/v1/audio/transcriptions", h.base))
        .bearer_auth(&h.infer)
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-cogitator-model"], "whisper");
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["text"], "hello from audio");
    h.finish().await;
}

#[tokio::test]
async fn ensure_loads_a_model_without_running_a_request() {
    let h = start_with("ensure", vec![engine("a", 2000, 1, 600)], vec![role("r", &["a"])]).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "installed");
    let r = h.client.post(format!("{}/v1/cogitator/ensure", h.base)).bearer_auth(&h.infer).json(&json!({"model": "r"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap()["serving"], "a");
    assert_eq!(Harness::state_of(&h.ledger().await, "a"), "ready");
    let missing = h.client.post(format!("{}/v1/cogitator/ensure", h.base)).bearer_auth(&h.infer).json(&json!({"model": "zzz"})).send().await.unwrap();
    assert_eq!(missing.status(), 404);
    h.finish().await;
}

#[tokio::test]
async fn installs_are_requested_by_agents_and_decided_by_the_owner() {
    let h = start("installs", vec![engine("a", 2000, 1, 600)]).await;
    let post = |path: &str, key: &str, body: Value| h.client.post(format!("{}{}", h.base, path)).bearer_auth(key).json(&body).send();

    let cat: Value = h.client.get(format!("{}/v1/cogitator/catalog", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert!(cat["models"].as_array().unwrap().iter().any(|m| m["id"] == "nomic-embed-text-v1.5"));

    assert_eq!(post("/v1/cogitator/installs", &h.infer, json!({"catalog_id": "not-a-model"})).await.unwrap().status(), 404);
    let req = post("/v1/cogitator/installs", &h.infer, json!({"catalog_id": "nomic-embed-text-v1.5"})).await.unwrap();
    assert_eq!(req.status(), 202);
    let req: Value = req.json().await.unwrap();
    assert_eq!(req["status"], "pending");
    assert_eq!(req["requested_by"], "test-infer");
    let id = req["id"].as_str().unwrap().to_string();

    let again: Value = post("/v1/cogitator/installs", &h.infer, json!({"catalog_id": "nomic-embed-text-v1.5"})).await.unwrap().json().await.unwrap();
    assert_eq!(again["id"], id, "asking twice returns the open request");

    let by_agent = post(&format!("/api/v1/installs/{id}/approve"), &h.infer, json!({})).await.unwrap();
    assert_eq!(by_agent.status(), 403, "an agent cannot approve its own request");

    let denied = post(&format!("/api/v1/installs/{id}/deny"), &h.manage, json!({})).await.unwrap();
    assert_eq!(denied.status(), 200);
    assert_eq!(denied.json::<Value>().await.unwrap()["status"], "denied");
    assert_eq!(post(&format!("/api/v1/installs/{id}/approve"), &h.manage, json!({})).await.unwrap().status(), 409);

    // An approved request downloads; this host's download source is unreachable, so it ends failed and says why.
    let second: Value = post("/v1/cogitator/installs", &h.infer, json!({"catalog_id": "nomic-embed-text-v1.5"})).await.unwrap().json().await.unwrap();
    let id2 = second["id"].as_str().unwrap().to_string();
    assert_eq!(post(&format!("/api/v1/installs/{id2}/approve"), &h.manage, json!({})).await.unwrap().status(), 202);
    let mut last = Value::Null;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let list: Value = h.client.get(format!("{}/v1/cogitator/installs", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
        last = list["requests"].as_array().unwrap().iter().find(|r| r["id"] == id2.as_str()).unwrap().clone();
        if last["status"] != "approved" {
            break;
        }
    }
    assert_eq!(last["status"], "failed");
    assert!(last["error"].as_str().unwrap().len() > 3);
    h.finish().await;
}

#[tokio::test]
async fn a_model_larger_than_the_memory_budget_is_refused_before_anything_downloads() {
    let dir = std::env::temp_dir().join(format!("cogitator-fit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let small = cogitator::installs::InstallQueue::open(dir.clone(), "http://127.0.0.1:9".into()).with_budget(std::sync::Arc::new(|| 6000));
    let err = small.request("gemma-4-12b-it-qat", "tester").unwrap_err();
    assert!(matches!(err, cogitator::installs::RequestError::DoesNotFit { need_mb: 8200, budget_mb: 6000, .. }), "{err}");
    assert!(err.to_string().contains("8200 MB") && err.to_string().contains("6000 MB"), "{err}");
    assert!(small.list().is_empty(), "a refused request leaves no entry in the queue");
    assert!(small.request("gemma-4-e2b-it-qat", "tester").is_ok(), "a 4000 MB model fits a 6000 MB budget");
    let roomy = cogitator::installs::InstallQueue::open(dir.clone(), "http://127.0.0.1:9".into()).with_budget(std::sync::Arc::new(|| 10_000));
    assert!(roomy.request("gemma-4-12b-it-qat", "tester").is_ok());
    let cpu = cogitator::installs::InstallQueue::open(dir.clone(), "http://127.0.0.1:9".into()).with_budget(std::sync::Arc::new(|| 0));
    assert!(cpu.request("nomic-embed-text-v1.5", "tester").is_ok(), "a CPU embedder reserves no memory and always fits");
    let _ = std::fs::remove_dir_all(&dir);
}

async fn rpc(gw: &cogitator::client::Gateway, method: &str, params: Value) -> Value {
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    cogitator::mcp::handle(gw, &msg).await.expect("a response")
}

fn tool_text(resp: &Value) -> Value {
    serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_mcp_tools_call_the_gateway_as_the_key_holder() {
    let h = start_with("mcp", vec![engine("chatty", 2000, 1, 600), engine("whisper", 1500, 1, 600)], vec![role("listen", &["whisper"])]).await;
    let gw = cogitator::client::Gateway::new(&h.base, &h.infer).unwrap();

    let init = rpc(&gw, "initialize", json!({"protocolVersion": "2025-06-18"})).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "cogitator");
    let list = rpc(&gw, "tools/list", json!({})).await;
    let names: Vec<_> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"cogitator_chat") && names.contains(&"cogitator_request_install"));
    assert!(!names.iter().any(|n| n.contains("approve")), "approval is the owner's, not a tool");
    assert!(cogitator::mcp::handle(&gw, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await.is_none());

    let models = rpc(&gw, "tools/call", json!({"name": "cogitator_models", "arguments": {}})).await;
    assert!(tool_text(&models)["data"].as_array().unwrap().iter().any(|m| m["id"] == "listen"));

    let chat = rpc(&gw, "tools/call", json!({"name": "cogitator_chat", "arguments": {"model": "chatty", "prompt": "hi"}})).await;
    let out = tool_text(&chat);
    assert_eq!(out["text"], "hello");
    assert_eq!(out["served_by"], "chatty");

    let wav = h.dir.join("a.wav");
    std::fs::write(&wav, b"RIFFfakeaudio").unwrap();
    let heard = rpc(&gw, "tools/call", json!({"name": "cogitator_transcribe", "arguments": {"model": "listen", "path": wav.to_string_lossy()}})).await;
    assert_eq!(tool_text(&heard)["text"], "hello from audio");

    let req = rpc(&gw, "tools/call", json!({"name": "cogitator_request_install", "arguments": {"catalog_id": "nomic-embed-text-v1.5"}})).await;
    assert_eq!(tool_text(&req)["status"], "pending");

    let denied = rpc(&gw, "tools/call", json!({"name": "cogitator_ledger", "arguments": {}})).await;
    assert_eq!(denied["result"]["isError"], true, "an infer key cannot read the ledger");
    let unknown = rpc(&gw, "nonsense", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32601);
    h.finish().await;
}

#[tokio::test]
async fn an_installed_catalog_model_becomes_servable_through_its_template() {
    let template = cogitator_core::config::RegisterTemplate {
        command: env!("CARGO_BIN_EXE_fake_engine").into(),
        args: vec!["--port".into(), "${PORT}".into(), "--name".into(), "registered".into(), "--startup-delay-ms".into(), "50".into()],
        priority: 1,
        idle_ttl_secs: 600,
        health_path: "/health".into(),
        startup_timeout_secs: 10,
        gated: false,
    };
    let h = start_full("register", vec![engine("a", 2000, 1, 600)], Vec::new(), [("embedding".to_string(), template)].into()).await;
    let nomic = || h.client.get(format!("{}/v1/models", h.base)).bearer_auth(&h.infer).send();
    let ids = |v: Value| v["data"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(!ids(nomic().await.unwrap().json().await.unwrap()).contains(&"nomic-embed-text-v1.5".to_string()));

    // Install the files by hand: the weights on disk and a lock record that names the catalog entry.
    let weights = h.dir.join("models").join("nomic.gguf");
    std::fs::create_dir_all(weights.parent().unwrap()).unwrap();
    std::fs::write(&weights, b"weights").unwrap();
    let record = json!({"models": [{
        "name": "nomic-embed-text-v1.5.Q8_0.gguf", "source": "hf:nomic-ai/nomic-embed-text-v1.5-GGUF", "revision": null,
        "sha256": "0".repeat(64), "size": 7, "trust": "pinned", "path": weights, "catalog": "nomic-embed-text-v1.5"
    }]});
    std::fs::write(h.dir.join("models").join("lock.json"), serde_json::to_vec(&record).unwrap()).unwrap();

    assert_eq!(h.manager.register_installed(), vec!["nomic-embed-text-v1.5".to_string()]);
    assert!(h.manager.register_installed().is_empty(), "registering twice adds nothing");
    assert!(ids(nomic().await.unwrap().json().await.unwrap()).contains(&"nomic-embed-text-v1.5".to_string()));
    let resp = h.chat("nomic-embed-text-v1.5", json!({})).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-cogitator-model"], "nomic-embed-text-v1.5");
}

#[tokio::test]
async fn a_model_an_engine_already_runs_is_not_registered_a_second_time() {
    let template = cogitator_core::config::RegisterTemplate {
        command: env!("CARGO_BIN_EXE_fake_engine").into(),
        args: vec!["-m".into(), "${MODEL}".into(), "--port".into(), "${PORT}".into()],
        priority: 1,
        idle_ttl_secs: 600,
        health_path: "/health".into(),
        startup_timeout_secs: 10,
        gated: false,
    };
    let dir = std::env::temp_dir().join(format!("cog-dupe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let weights = dir.join("nomic.gguf");
    std::fs::write(&weights, b"weights").unwrap();
    let path = weights.to_string_lossy().replace('\\', "/");
    let mut hand_written = engine("hand-written-name", 2000, 1, 600);
    hand_written.args = vec!["-m".into(), path.clone(), "--port".into(), "${PORT}".into()];
    let h = start_full("dupe", vec![hand_written], Vec::new(), [("embedding".to_string(), template)].into()).await;
    let record = json!({"models": [{
        "name": "nomic-embed-text-v1.5.Q8_0.gguf", "source": "hf:nomic-ai/nomic-embed-text-v1.5-GGUF", "revision": null,
        "sha256": "0".repeat(64), "size": 7, "trust": "pinned", "path": path, "catalog": "nomic-embed-text-v1.5"
    }]});
    std::fs::create_dir_all(h.dir.join("models")).unwrap();
    std::fs::write(h.dir.join("models").join("lock.json"), serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(h.manager.register_installed().is_empty());
    assert_eq!(h.manager.model_ids(), vec!["hand-written-name".to_string()]);
}

// ---- fleet: several machines behind one front door ----

fn broken(id: &str) -> EngineConfig {
    EngineConfig { command: "/no/such/engine".into(), ..engine(id, 1000, 1, 600) }
}

fn peer_of(name: &str, far: &Harness) -> cogitator_core::config::PeerConfig {
    cogitator_core::config::PeerConfig { name: name.into(), url: far.base.clone(), urls: Vec::new(), key: Some(far.manage.clone()), key_file: None }
}

fn refusing(name: &str, chain: &[&str]) -> RoleConfig {
    RoleConfig { degrade: cogitator_core::config::Degrade::Refuse, ..role(name, chain) }
}

async fn node(tag: &str, name: &str, engines: Vec<EngineConfig>, roles: Vec<RoleConfig>, peers: Vec<cogitator_core::config::PeerConfig>) -> Harness {
    start_node(tag, name, engines, roles, Default::default(), peers).await
}

/// Waits until the poller has heard from the peer, so `/v1/models` and `/api/v1/hosts` have its answer.
async fn wait_for_peer_models(h: &Harness, id: &str) {
    for _ in 0..40 {
        let v: Value = h.client.get(format!("{}/v1/models", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
        if v["data"].as_array().unwrap().iter().any(|m| m["id"] == id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{id} never appeared in /v1/models");
}

#[tokio::test]
async fn a_role_falls_over_to_a_peer_and_says_where_it_was_served() {
    let far = node("fleet-far", "far", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let near = node(
        "fleet-near",
        "near",
        vec![broken("alpha")],
        vec![role("main", &["alpha", "beta@far"])],
        vec![peer_of("far", &far)],
    )
    .await;

    let resp = near.chat("main", json!({})).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-cogitator-host"], "far");
    assert_eq!(resp.headers()["x-cogitator-chain-position"], "2/2");
    assert_eq!(resp.headers()["x-cogitator-degraded"], "true");
    assert_eq!(resp.headers()["x-cogitator-model"], "beta");
    let body: Value = resp.json().await.unwrap();
    // The peer was asked for its own name for the model, not `beta@far`.
    assert_eq!(body["model"], "beta");
    assert_eq!(body["served_by"], "beta");

    // A model on a peer can also be asked for directly.
    let direct = near.chat("beta@far", json!({})).await;
    assert_eq!(direct.status(), 200);
    assert_eq!(direct.headers()["x-cogitator-host"], "far");
    assert_eq!(direct.headers()["x-cogitator-chain-position"], "1/1");
    assert!(direct.headers().get("x-cogitator-degraded").is_none());
    near.finish().await;
    far.finish().await;
}

struct EmbeddingPeer {
    config: cogitator_core::config::PeerConfig,
    calls: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    fail: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<usize>>>,
    capabilities: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
    barrier: std::sync::Arc<tokio::sync::Barrier>,
    reply: std::sync::Arc<std::sync::Mutex<EmbeddingReply>>,
    server: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
struct EmbeddingReply {
    model: String,
    stall: bool,
    stall_body: bool,
    raw: Option<(u16, String, String)>,
    dimensions: usize,
    usage: Option<Value>,
}

async fn embedding_peer(name: &str, hash: &str, delay_ms: u64) -> EmbeddingPeer {
    embedding_peer_with_barrier(name, hash, delay_ms, 1).await
}

async fn embedding_peer_with_barrier(name: &str, hash: &str, delay_ms: u64, parties: usize) -> EmbeddingPeer {
    use axum::{Json, Router, response::IntoResponse, routing::{get, post}};
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let fail = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(parties));

    let reply = std::sync::Arc::new(std::sync::Mutex::new(EmbeddingReply { model: "vectors".into(), stall: false, stall_body: false, raw: None, dimensions: 1, usage: None }));
    let fingerprint = json!({"models": [{"id": "vectors", "kind": "embedding", "fingerprint": {"model": "vectors", "sha256": hash, "dimension": 768}}], "roles": [{"id": "peer-embed", "chain": ["vectors"]}]});
    let capabilities = std::sync::Arc::new(std::sync::Mutex::new(Some(fingerprint)));
    let router = Router::new()
        .route("/v1/models", get(|| async { Json(json!({"data": [{"id": "vectors"}]})) }))
        .route("/v1/cogitator/capabilities", get({
            let capabilities = capabilities.clone();
            move || {
                let doc = capabilities.lock().unwrap().clone();
                async move { match doc { Some(doc) => Json(doc).into_response(), None => axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response() } }
            }
        }))
        .route("/v1/embeddings", post({
            let (calls, fail, reply, barrier) = (calls.clone(), fail.clone(), reply.clone(), barrier.clone());
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let (calls, fail, reply, barrier) = (calls.clone(), fail.clone(), reply.clone(), barrier.clone());
                async move {
                    let number = {
                        let mut calls = calls.lock().unwrap();
                        calls.push(json!({"body": body, "class": headers.get("x-cogitator-class").and_then(|h| h.to_str().ok()), "via": headers.get("x-cogitator-via").and_then(|h| h.to_str().ok())}));
                        calls.len()
                    };
                    let fail_this_request = fail.lock().unwrap().contains(&number);
                    let reply = reply.lock().unwrap().clone();
                    if number == 1 {
                        tokio::time::timeout(Duration::from_secs(5), barrier.wait()).await.unwrap();
                    }
                    if reply.stall { std::future::pending::<()>().await; }
                    if reply.stall_body {
                        let body = axum::body::Body::from_stream(futures_util::stream::pending::<Result<axum::body::Bytes, std::io::Error>>());
                        return axum::http::Response::builder().header("x-cogitator-model", &reply.model).body(body).unwrap();
                    }
                    if let Some((status, content_type, body)) = reply.raw {
                        return axum::http::Response::builder().status(status).header("content-type", content_type).header("x-cogitator-model", &reply.model).header("x-cogitator-retry", "later").header("x-cogitator-error", "upstream").header("retry-after", "7").body(axum::body::Body::from(body)).unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if fail_this_request {
                        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "busy"}))).into_response();
                    }
                    let input = body["input"].as_array().cloned().unwrap_or_else(|| vec![body["input"].clone()]);
                    let data: Vec<_> = input.iter().enumerate().rev().map(|(index, text)| {
                        let number = text.as_str().unwrap().parse::<u64>().unwrap();
                        let embedding = if body["encoding_format"] == "base64" {
                            use base64::Engine as _;
                            json!(base64::engine::general_purpose::STANDARD.encode((number as f32).to_le_bytes()))
                        } else { json!(vec![number; reply.dimensions]) };
                        json!({"object": "embedding", "index": index, "embedding": embedding})
                    }).collect();
                    let usage = reply.usage.unwrap_or_else(|| json!({"prompt_tokens": input.len(), "total_tokens": input.len() * 2}));
                    let mut answer = json!({"object": "list", "model": "vectors", "data": data});
                    if !usage.is_null() { answer["usage"] = usage; }
                    ([("x-cogitator-model", reply.model)], Json(answer)).into_response()
                }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    EmbeddingPeer { config: cogitator_core::config::PeerConfig { name: name.into(), url, urls: Vec::new(), key: None, key_file: None }, calls, fail, capabilities, barrier, reply, server }
}

#[tokio::test]
async fn embedding_spread_splits_in_parallel_preserves_order_retries_and_excludes_other_weights() {

    let a = embedding_peer_with_barrier("a", "same", 100, 2).await;
    let b = embedding_peer_with_barrier("b", "same", 1, 2).await;
    let different = embedding_peer("different", "other", 0).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b", "vectors@different"]) };
    let h = node("embedding-spread", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone(), different.config.clone()]).await;
    wait_for_peer_models(&h, "vectors@a").await;
    wait_for_peer_models(&h, "vectors@b").await;
    wait_for_peer_models(&h, "vectors@different").await;
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>(), "encoding_format": "float", "dimensions": 768});
    let pending = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send();
    let release = async {
        tokio::time::timeout(Duration::from_secs(5), async { a.barrier.wait().await; b.barrier.wait().await; }).await.unwrap();
    };
    let (response, _) = tokio::join!(pending, release);
    let response = response.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-host"], "a,b");
    assert_eq!(response.headers()["x-cogitator-model"], "vectors");
    assert_eq!(response.headers()["x-cogitator-chain-position"], "1/3,2/3");
    let answer: Value = response.json().await.unwrap();
    assert_eq!(answer["model"], "embed");
    assert_eq!(answer["usage"], json!({"prompt_tokens": 8, "total_tokens": 16}));
    for (i, row) in answer["data"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["index"], i);
        assert_eq!(row["embedding"], json!([i]));
    }
    for peer in [&a, &b] {
        let calls = peer.calls.lock().unwrap();
        assert_eq!(calls[0]["body"]["input"].as_array().unwrap().len(), 4);
        assert_eq!(calls[0]["body"]["model"], "vectors");
        assert_eq!(calls[0]["body"]["dimensions"], 768);
        assert_eq!(calls[0]["class"], "low");
        assert_eq!(calls[0]["via"], "front");
    }
    let single = json!({"model": "embed", "input": "9"});
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&single).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-host"], "b");
    a.fail.lock().unwrap().insert(2);
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-host"], "b");
    let answer: Value = response.json().await.unwrap();
    assert_eq!(answer["data"].as_array().unwrap().len(), 8);
    assert_eq!(answer["usage"], json!({"prompt_tokens": 8, "total_tokens": 16}));
    for (i, row) in answer["data"].as_array().unwrap().iter().enumerate() { assert_eq!(row["embedding"], json!([i])); }
    assert!(b.calls.lock().unwrap().iter().all(|call| call["class"] == "low"));
    assert_eq!(a.calls.lock().unwrap().len(), 2);
    assert_eq!(b.calls.lock().unwrap().len(), 4);
    assert!(different.calls.lock().unwrap().is_empty());
    b.fail.lock().unwrap().insert(5);
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 503);
    assert_eq!(response.json::<Value>().await.unwrap()["error"], "busy");
    assert_eq!(a.calls.lock().unwrap().len(), 2, "the failed member stays out during cooldown");
    assert!(different.calls.lock().unwrap().is_empty());
    h.finish().await;
    for peer in [a, b, different] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_relays_unsplit_responses_unchanged() {

    let a = embedding_peer("a", "same", 0).await;
    let b = embedding_peer("b", "same", 0).await;
    let raw = "{ \"model\": \"upstream\", \"data\": [], \"usage\": {} }\n";
    for peer in [&a, &b] { peer.reply.lock().unwrap().raw = Some((201, "application/json; charset=utf-8".into(), raw.into())); }
    let chain = &["vectors@a", "vectors@b"];
    let roles = vec![role("plain", chain), RoleConfig { spread: true, ..role("embed", chain) }, RoleConfig { spread: true, ..role("alone", &["vectors@a"]) }];
    let h = node("embedding-unsplit", "front", vec![], roles, vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    for (model, input) in [("embed", json!(["1", "2"])), ("alone", json!((0..8).map(|i| i.to_string()).collect::<Vec<_>>()))] {
        let mut answers = Vec::new();
        for role in ["plain", model] {
            let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&json!({"model": role, "input": input})).send().await.unwrap();
            answers.push((response.status(), response.headers()["content-type"].clone(), response.headers()["x-cogitator-retry"].clone(), response.headers()["x-cogitator-error"].clone(), response.headers()["retry-after"].clone(), response.bytes().await.unwrap()));
        }
        assert_eq!(answers[0], answers[1]);
        assert_eq!(answers[1].0, 201);
        assert_eq!(answers[1].3, "upstream");
        assert_eq!(answers[1].4, "7");
        assert_eq!(answers[1].5, raw);
    }
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_relays_token_and_uncountable_inputs() {
    let peer = embedding_peer("a", "same", 0).await;
    let other = embedding_peer("b", "same", 0).await;
    let raw = "{ \"model\": \"vectors\", \"data\": [] }\n";
    for member in [&peer, &other] { member.reply.lock().unwrap().raw = Some((200, "application/json; charset=utf-8".into(), raw.into())); }
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-inputs", "front", vec![], vec![pool], vec![peer.config.clone(), other.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    for input in [json!([1, 2, 3]), json!([1, 2, 3, 4, 5, 6, 7, 8]), json!({"text": "1"}), json!(42), Value::Null] {
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&json!({"model": "embed", "input": input})).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "application/json; charset=utf-8");
        assert_eq!(response.bytes().await.unwrap(), raw);
        let calls: Vec<_> = [&peer, &other].into_iter().flat_map(|member| member.calls.lock().unwrap().clone()).collect();
        assert_eq!(calls.iter().filter(|call| call["body"]["input"] == input).count(), 1);
    }
    h.finish().await;
    for member in [peer, other] { member.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_retries_a_different_served_model_and_cools_the_member() {
    for all_wrong in [false, true] {

        let a = embedding_peer("a", "same", 0).await;
        let b = embedding_peer("b", "same", 0).await;
        a.reply.lock().unwrap().model = "fallback".into();
        if all_wrong { b.reply.lock().unwrap().model = "fallback".into(); }
        let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
        let h = node("embedding-model", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
        for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
        let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
        if all_wrong {
            assert_eq!(response.status(), 503);
            let error: Value = response.json().await.unwrap();
            assert_eq!(error["error"]["code"], "embedding_chunk_failed");
            assert!(error["error"]["message"].as_str().unwrap().contains("expected vectors"));
        } else {
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["x-cogitator-host"], "b");
            assert_eq!(response.json::<Value>().await.unwrap()["data"].as_array().unwrap().len(), 8);
            assert_eq!(b.calls.lock().unwrap().len(), 2);
            let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
            assert_eq!(response.status(), 200);
        }
        assert_eq!(a.calls.lock().unwrap().len(), 1);
        h.finish().await;
        for peer in [a, b] { peer.server.abort(); }
    }
}

#[tokio::test]
async fn embedding_spread_times_out_stalled_headers_and_bodies_and_retries() {
    for (stall_body, all_stalled) in [(false, false), (true, false), (false, true)] {

        let a = embedding_peer("a", "same", 0).await;
        let b = embedding_peer("b", "same", 0).await;
        {
            let mut reply = a.reply.lock().unwrap();
            reply.stall = !stall_body;
            reply.stall_body = stall_body;
        }
        if all_stalled { b.reply.lock().unwrap().stall = true; }
        let pool = RoleConfig { spread: true, spread_timeout_secs: 1, ..role("embed", &["vectors@a", "vectors@b"]) };
        let h = node("embedding-timeout", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
        for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
        let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
        let started = std::time::Instant::now();
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).timeout(Duration::from_secs(5)).send().await.unwrap();
        if all_stalled {
            assert_eq!(response.status(), 503);
            let error: Value = response.json().await.unwrap();
            assert_eq!(error["error"]["code"], "embedding_chunk_failed");
            assert!(error["error"]["message"].as_str().unwrap().contains("timed out"));
        } else {
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["x-cogitator-host"], "b");
            assert_eq!(response.json::<Value>().await.unwrap()["data"].as_array().unwrap().len(), 8);
            assert_eq!(b.calls.lock().unwrap().len(), 2);
            let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(a.calls.lock().unwrap().len(), 1);
        }
        assert!(started.elapsed() >= Duration::from_secs(1));
        h.finish().await;
        for peer in [a, b] { peer.server.abort(); }
    }
}

#[tokio::test]
async fn embedding_spread_reassembles_base64_vectors_in_input_order() {
    use base64::Engine as _;

    let a = embedding_peer("a", "same", 20).await;
    let b = embedding_peer("b", "same", 0).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["peer-embed@a", "vectors@b"]) };
    let h = node("embedding-base64", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>(), "encoding_format": "base64"});
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let answer: Value = response.json().await.unwrap();
    assert_eq!(answer["data"].as_array().unwrap().len(), 8);
    assert_eq!(answer["usage"], json!({"prompt_tokens": 8, "total_tokens": 16}));
    for (i, row) in answer["data"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["index"], i);
        assert_eq!(row["embedding"], base64::engine::general_purpose::STANDARD.encode((i as f32).to_le_bytes()));
    }
    for peer in [&a, &b] { assert_eq!(peer.calls.lock().unwrap()[0]["body"]["encoding_format"], "base64"); }
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_rejects_empty_and_nested_inputs_before_forwarding() {
    let peer = embedding_peer("a", "same", 0).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a"]) };
    let h = node("embedding-invalid-input", "front", vec![], vec![pool], vec![peer.config.clone()]).await;
    for input in [json!([]), json!([[1, 2], [3]]), json!([["a"], ["b"]])] {
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&json!({"model": "embed", "input": input})).send().await.unwrap();
        assert_eq!(response.status(), 400);
        let answer: Value = response.json().await.unwrap();
        assert_eq!(answer["error"]["code"], "bad_request");
        assert!(answer["error"]["message"].is_string());
    }
    assert!(peer.calls.lock().unwrap().is_empty());
    h.finish().await;
    peer.server.abort();
}

#[tokio::test]
async fn embedding_spread_falls_back_without_hashes_or_while_capabilities_are_pending() {
    for missing_document in [false, true] {
        let a = embedding_peer("a", "", 0).await;
        let b = embedding_peer("b", "", 0).await;
        if missing_document {
            *a.capabilities.lock().unwrap() = None;
            *b.capabilities.lock().unwrap() = None;
        } else {
            for peer in [&a, &b] { peer.capabilities.lock().unwrap().as_mut().unwrap()["models"][0]["fingerprint"]["sha256"] = Value::Null; }
        }
        let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
        let h = node("embedding-fallback", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
        for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
        let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-cogitator-host"], "a");
        assert_eq!(response.json::<Value>().await.unwrap()["model"], "vectors");
        assert_eq!(a.calls.lock().unwrap().len(), 1);
        assert!(b.calls.lock().unwrap().is_empty());
        h.finish().await;
        for peer in [a, b] { peer.server.abort(); }
    }
}

#[tokio::test]
async fn embedding_spread_relays_client_errors_without_retry_or_cooldown() {
    let a = embedding_peer("a", "same", 0).await;
    let b = embedding_peer("b", "same", 0).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-client-error", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
    for status in [400, 404, 422, 429] {
        let raw = format!(" engine says {status}\n");
        for peer in [&a, &b] { peer.reply.lock().unwrap().raw = Some((status, "text/plain".into(), raw.clone())); }
        let before: Vec<_> = [&a, &b].iter().map(|p| p.calls.lock().unwrap().len()).collect();
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["retry-after"], "7");
        assert_eq!(response.bytes().await.unwrap(), raw);
        for (peer, before) in [&a, &b].iter().zip(before) { assert_eq!(peer.calls.lock().unwrap().len(), before + 1); }
        for peer in [&a, &b] { peer.reply.lock().unwrap().raw = None; }
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-cogitator-host"], "a,b");
    }
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_skips_peer_key_errors_for_one_request_and_records_retries() {
    let a = embedding_peer("a", "same", 0).await;
    let b = embedding_peer("b", "same", 0).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-peer-key", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
    for status in [401, 403] {
        a.reply.lock().unwrap().raw = Some((status, "text/plain".into(), "wrong peer key\n".into()));
        let before = a.calls.lock().unwrap().len();
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-cogitator-host"], "b");
        assert_eq!(a.calls.lock().unwrap().len(), before + 1);
        let activity: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
        assert!(activity["recent"][0]["tried"].as_array().unwrap().iter().any(|value| value.as_str().unwrap().contains(&status.to_string())));
        a.reply.lock().unwrap().raw = None;
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-cogitator-host"], "a,b");
    }
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_retries_elastic_503_without_cooldown() {
    let a = embedding_peer("a", "same", 0).await;
    let b = embedding_peer("b", "same", 0).await;
    a.capabilities.lock().unwrap().as_mut().unwrap()["models"][0]["elastic"] = json!(true);
    a.reply.lock().unwrap().raw = Some((503, "text/plain".into(), "stepped aside\n".into()));
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-elastic", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-host"], "b");
    a.reply.lock().unwrap().raw = None;
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-host"], "a,b");
    assert_eq!(a.calls.lock().unwrap().len(), 2);
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_refuse_uses_only_chain_position_one() {
    let a = embedding_peer("a", "same", 0).await;
    let b = embedding_peer("b", "same", 0).await;
    let pool = RoleConfig { spread: true, ..refusing("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-refuse", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-chain-position"], "1/2");
    assert_eq!(response.json::<Value>().await.unwrap()["model"], "vectors");
    a.reply.lock().unwrap().raw = Some((403, "text/plain".into(), "peer key rejected\n".into()));
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 403);
    assert_eq!(response.bytes().await.unwrap(), "peer key rejected\n");
    assert!(b.calls.lock().unwrap().is_empty());
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_cools_the_member_whose_vectors_disagree_with_chunk_zero() {
    let a = embedding_peer("a", "same", 0).await;
    let b = embedding_peer("b", "same", 0).await;
    b.reply.lock().unwrap().dimensions = 2;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-dimension", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let bulk = json!({"model": "embed", "input": (0..8).map(|i| i.to_string()).collect::<Vec<_>>()});
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 502);
    assert_eq!(response.json::<Value>().await.unwrap()["error"]["code"], "embedding_dimension_mismatch");
    b.reply.lock().unwrap().dimensions = 1;
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-host"], "a");
    assert_eq!(b.calls.lock().unwrap().len(), 1);
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_unsplit_prefers_the_member_with_fewer_requests_in_flight() {
    let a = embedding_peer_with_barrier("a", "same", 0, 2).await;
    let b = embedding_peer("b", "same", 0).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-in-flight", "front", vec![], vec![pool], vec![a.config.clone(), b.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let single = json!({"model": "embed", "input": "1"});
    let first = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&single).send();
    let second = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while a.calls.lock().unwrap().is_empty() { tokio::task::yield_now().await; }
            let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&single).send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["x-cogitator-host"], "b");
            a.barrier.wait().await;
        }).await.unwrap();
    };
    let (first, _) = tokio::join!(first, second);
    assert_eq!(first.unwrap().headers()["x-cogitator-host"], "a");
    h.finish().await;
    for peer in [a, b] { peer.server.abort(); }
}

#[tokio::test]
async fn embedding_spread_local_client_errors_preserve_bytes_and_do_not_retry() {
    let mut a = engine("embed-gemma2", 500, 1, 600);
    let mut b = engine("b", 500, 1, 600);
    for engine in [&mut a, &mut b] { engine.args.push("--embedding".into()); }
    let pool = RoleConfig { spread: true, trust_unhashed: true, ..role("embed", &["embed-gemma2", "b"]) };
    let port = a.port;
    let h = start_with("embedding-local-client-error", vec![a, b], vec![pool]).await;
    let single = json!({"model": "embed", "input": "wrong prefix"});
    for attempt in 0..2 {
        let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&single).send().await.unwrap();
        assert_eq!(response.status(), 400);
        let direct = h.client.post(format!("http://127.0.0.1:{port}/v1/embeddings")).json(&json!({"model": "embed-gemma2", "input": "wrong prefix"})).send().await.unwrap();
        assert_eq!(response.bytes().await.unwrap(), direct.bytes().await.unwrap());
        assert!(!h.manager.loaded_ids().iter().any(|id| id == "b"));
        let activity: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
        assert_eq!(activity["recent"][0]["woke"], attempt == 0);
    }
    h.finish().await;
}

#[tokio::test]
async fn embedding_spread_local_chunks_accept_missing_usage_and_record_wakes() {
    let mut a = engine("a", 500, 1, 600);
    let mut b = engine("b", 500, 1, 600);
    for engine in [&mut a, &mut b] { engine.args.push("--embedding".into()); }
    let pool = RoleConfig { spread: true, trust_unhashed: true, ..role("embed", &["a", "b"]) };
    let h = start_with("embedding-local", vec![a, b], vec![pool]).await;
    let bulk = json!({"model": "embed", "input": ["a", "b", "c", "d", "e", "f", "g", "h"]});
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&bulk).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-chain-position"], "1/2,2/2");
    assert_eq!(response.headers()["x-cogitator-model"], "a,b");
    let answer: Value = response.json().await.unwrap();
    assert_eq!(answer["usage"], json!({}));
    assert_eq!(answer["data"].as_array().unwrap().len(), 8);
    assert_eq!(answer["data"][0]["embedding"][0], 1);
    assert_eq!(answer["data"][7]["embedding"][7], 1);
    let activity: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(activity["recent"][0]["woke"], true);
    assert_eq!(activity["recent"][0]["position"], 1);
    assert_eq!(activity["recent"][0]["of"], 2);
    assert_eq!(activity["recent"][0]["host"], "test");
    h.finish().await;
}

#[test]
fn check_warns_about_more_than_two_engine_backups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("backups.toml");
    std::fs::write(&path, "data_dir = \"d\"\nname = \"near\"\n[[peers]]\nname = \"far\"\nurl = \"http://127.0.0.1:9\"\n[[engines]]\nid = \"heavy\"\ncommand = \"unused\"\nport = 9000\nmemory_mb = 100\nbackups = [\"heavy@far\", \"small@far\", \"tiny@far\"]\n").unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cogitator"));
    command.arg("--config").arg(&path).arg("check").env("COGITATOR_NO_NOTIFY", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout).unwrap().contains("config ok: 1 engine(s)"));
    assert!(String::from_utf8(output.stderr).unwrap().contains("warning: engine heavy lists 3 backups"));
}

#[tokio::test]
async fn direct_engine_backups_obey_the_gate_headers_and_explicit_chains() {
    let far = node("backup-gate-far", "far", vec![engine("heavy", 1000, 1, 600), engine("small", 1000, 1, 600)], vec![], vec![]).await;
    for (index, backup) in ["heavy", "small"].iter().enumerate() {
        let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, games: vec!["Game.exe".into()], ..Default::default() }));
        let cfg = cogitator_core::config::GateConfig { games: vec!["Game.exe".into()], game_holdoff_secs: 0, notify: false, ..Default::default() };
        let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(cfg, Box::new(Dial(dial.clone()))));
        let mut heavy = engine("heavy", 2000, 1, 600);
        heavy.gated = true;
        heavy.backups = vec![format!("{backup}@far")];
        let near = start_node_gated(&format!("backup-gate-{index}"), "near", vec![heavy, engine("light", 0, 1, 600)], vec![role("work", &["heavy", "light"])], Default::default(), vec![peer_of("far", &far)], Some(gate.clone())).await;
        assert_eq!(near.manager.candidates("heavy"), vec!["heavy".to_string(), format!("{backup}@far")]);
        assert_eq!(near.manager.candidates("work"), vec!["heavy", "light"]);
        assert_eq!(near.manager.role_names(), vec![("work".into(), vec!["heavy".into(), "light".into()])]);
        assert!(!near.manager.is_spread("heavy"));

        let response = near.chat("heavy", json!({})).await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-cogitator-host"], "far");
        assert_eq!(response.headers()["x-cogitator-model"], *backup);
        assert_eq!(response.headers()["x-cogitator-chain-position"], "2/2");
        assert_eq!(response.headers().get("x-cogitator-degraded").is_some(), *backup != "heavy");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["model"], *backup);
        assert_eq!(body["served_by"], *backup);
        assert!(!near.manager.is_loaded("heavy"));

        let role_response = near.chat("work", json!({})).await;
        assert_eq!(role_response.status(), 200);
        assert_eq!(role_response.headers()["x-cogitator-host"], "near");
        assert_eq!(role_response.headers()["x-cogitator-model"], "light");
        assert_eq!(role_response.headers()["x-cogitator-chain-position"], "2/2");
        let forwarded = near.client.post(format!("{}/v1/chat/completions", near.base)).bearer_auth(&near.infer).header("x-cogitator-via", "front").json(&json!({"model": "heavy", "messages": []})).send().await.unwrap();
        assert_eq!(forwarded.status(), 503);
        assert!(forwarded.json::<Value>().await.unwrap()["error"]["message"].as_str().unwrap().contains("already forwarded"));

        let pinned = near.chat(&format!("{backup}@far"), json!({})).await;
        assert_eq!(pinned.status(), 200);
        assert_eq!(pinned.headers()["x-cogitator-chain-position"], "1/1");
        assert!(pinned.headers().get("x-cogitator-degraded").is_none());
        let catalog: Value = near.client.get(format!("{}/api/v1/catalog", near.base)).bearer_auth(&near.manage).send().await.unwrap().json().await.unwrap();
        let engines = catalog["engines"].as_array().unwrap();
        assert_eq!(engines.iter().find(|e| e["id"] == "heavy").unwrap()["backups"], json!([format!("{backup}@far")]));
        assert_eq!(engines.iter().find(|e| e["id"] == "light").unwrap()["backups"], json!([]));

        dial.lock().unwrap().games.clear();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !gate.sample().games.is_empty() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        let local = near.chat("heavy", json!({})).await;
        assert_eq!(local.status(), 200);
        assert_eq!(local.headers()["x-cogitator-host"], "near");
        assert_eq!(local.headers()["x-cogitator-model"], "heavy");
        assert_eq!(local.headers()["x-cogitator-chain-position"], "1/2");
        assert!(local.headers().get("x-cogitator-degraded").is_none());
        near.finish().await;
    }
    far.finish().await;
}

#[tokio::test]
async fn direct_engine_backups_finish_busy_work_and_take_new_work_during_pressure() {
    let far = node("backup-pressure-far", "far", vec![engine("small", 1000, 1, 600)], vec![], vec![]).await;
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, vram_total_mb: Some(16000), vram_free_mb: Some(15000), vram_cogitator_mb: Some(1000), ..Default::default() }));
    let cfg = cogitator_core::config::GateConfig { pressure_drain_secs: 15, ..pressure_config() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(cfg, Box::new(Dial(dial.clone()))));
    let mut heavy = engine("heavy", 4000, 1, 600);
    heavy.backups = vec!["small@far".into()];
    let near = start_node_gated("backup-pressure-near", "near", vec![heavy], vec![], Default::default(), vec![peer_of("far", &far)], Some(gate)).await;
    let running = slow_chat(&near, &near.infer, "heavy", 6500);
    wait_for_model(&near, "heavy", false, 1).await;
    dial.lock().unwrap().vram_free_mb = Some(2000);
    wait_for_model(&near, "heavy", true, 1).await;
    let next = near.chat("heavy", json!({})).await;
    assert_eq!(next.status(), 200);
    assert_eq!(next.headers()["x-cogitator-host"], "far");
    assert_eq!(next.headers()["x-cogitator-model"], "small");
    assert_eq!(next.headers()["x-cogitator-chain-position"], "2/2");
    let finished = running.await.unwrap();
    assert_eq!(finished.status(), 200);
    assert_eq!(finished.headers()["x-cogitator-model"], "heavy");
    assert!(wait_for_state(&near, "heavy", "installed", 5).await);
    let next = near.chat("heavy", json!({})).await;
    assert_eq!(next.status(), 200);
    assert_eq!(next.headers()["x-cogitator-model"], "small");
    assert_eq!(next.headers()["x-cogitator-degraded"], "true");
    assert!(!near.manager.is_loaded("heavy"));
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn direct_engine_backups_skip_a_dead_peer_after_a_crash_or_server_error() {
    let far = node("backup-errors-far", "far", vec![engine("small", 1000, 1, 600)], vec![], vec![]).await;
    for (index, flag) in ["--crash-on-chat", "--error-on-chat", "--busy"].iter().enumerate() {
        let mut heavy = engine("heavy", 2000, 1, 600);
        heavy.args.push((*flag).into());
        heavy.elastic = *flag == "--busy";
        heavy.backups = vec!["heavy@dead".into(), "small@far".into()];
        let dead = cogitator_core::config::PeerConfig { name: "dead".into(), url: format!("http://127.0.0.1:{}", free_port()), urls: vec![], key: None, key_file: None };
        let near = node(&format!("backup-errors-{index}"), "near", vec![heavy], vec![], vec![dead, peer_of("far", &far)]).await;
        let response = near.chat("heavy", json!({})).await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-cogitator-host"], "far");
        assert_eq!(response.headers()["x-cogitator-model"], "small");
        assert_eq!(response.headers()["x-cogitator-chain-position"], "3/3");
        assert_eq!(response.headers()["x-cogitator-degraded"], "true");
        if *flag == "--crash-on-chat" {
            assert!(!near.manager.is_loaded("heavy"));
        }
        near.finish().await;
    }
    far.finish().await;
}

#[tokio::test]
async fn a_local_primary_answers_before_any_peer_is_tried() {
    let far = node("fleet-far2", "far", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let near = node(
        "fleet-near2",
        "near",
        vec![engine("gamma", 2000, 1, 600)],
        vec![role("main", &["gamma", "beta@far"])],
        vec![peer_of("far", &far)],
    )
    .await;

    let resp = near.chat("main", json!({})).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-cogitator-host"], "near");
    assert_eq!(resp.headers()["x-cogitator-chain-position"], "1/2");
    assert!(resp.headers().get("x-cogitator-degraded").is_none());
    assert_eq!(Harness::state_of(&far.ledger().await, "beta"), "installed", "the peer's engine was never started");
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn peer_models_and_the_hosts_view_come_from_the_poller() {
    let far = node("fleet-far3", "far", vec![engine("beta", 2000, 1, 600)], vec![role("fast", &["beta"])], vec![]).await;
    let near = node("fleet-near3", "near", vec![engine("gamma", 2000, 1, 600)], vec![], vec![peer_of("far", &far)]).await;
    wait_for_peer_models(&near, "beta@far").await;
    wait_for_peer_models(&near, "fast@far").await;

    let hosts: Value = near
        .client
        .get(format!("{}/api/v1/hosts", near.base))
        .bearer_auth(&near.manage)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hosts["self"]["name"], "near");
    assert_eq!(hosts["peers"][0]["name"], "far");
    assert_eq!(hosts["peers"][0]["up"], true);
    // The peer was given a manage key, so its memory ledger shows too.
    assert!(hosts["peers"][0]["ledger"]["budget_mb"].as_u64().unwrap() > 0);

    let weak = near.client.get(format!("{}/api/v1/hosts", near.base)).bearer_auth(&near.infer).send().await.unwrap();
    assert_eq!(weak.status(), 403);
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn a_dead_peer_is_skipped_and_the_failure_names_every_link() {
    let dead = cogitator_core::config::PeerConfig {
        name: "dead".into(),
        url: format!("http://127.0.0.1:{}", free_port()),
        urls: Vec::new(),
        key: Some("cog_x".into()),
        key_file: None,
    };
    let near = node("fleet-near4", "near", vec![broken("alpha")], vec![role("main", &["alpha", "beta@dead"])], vec![dead]).await;
    let resp = near.chat("main", json!({})).await;
    assert_eq!(resp.status(), 503);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["code"], "chain_exhausted");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("near/alpha"), "{message}");
    assert!(message.contains("dead/beta"), "{message}");
    near.finish().await;
}

/// A peer with two addresses whose first one is dead is reached on the second, and the host list shows which is in use.
#[tokio::test]
async fn a_peer_with_a_dead_first_address_is_reached_on_the_next_one() {
    let far = node("fleet-far-urls", "far", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let both = cogitator_core::config::PeerConfig {
        name: "far".into(),
        url: format!("http://127.0.0.1:{}", free_port()),
        urls: vec![far.base.clone()],
        key: Some(far.manage.clone()),
        key_file: None,
    };
    let near = node("fleet-near-urls", "near", vec![broken("alpha")], vec![role("main", &["alpha", "beta@far"])], vec![both]).await;
    let resp = near.chat("main", json!({})).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let hosts: Value = near.client.get(format!("{}/api/v1/hosts", near.base)).bearer_auth(&near.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(hosts["peers"][0]["url"], far.base.trim_end_matches('/'));
    assert_eq!(hosts["peers"][0]["up"], true);
    near.finish().await;
    far.finish().await;
}

/// A front-door machine whose first link is a dead peer (Alpha is down), with two live peers behind it. A burst of requests
/// at once must all be answered by the first live link, and when that machine goes away too the next one takes over.
#[tokio::test]
async fn a_burst_is_answered_through_the_remaining_peers_when_the_first_machine_is_down() {
    let bravo = node("stress-bravo", "bravo", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let bazzite = node("stress-bazzite", "bazzite", vec![engine("gamma", 2000, 1, 600)], vec![], vec![]).await;
    let alpha = cogitator_core::config::PeerConfig { name: "alpha".into(), url: format!("http://127.0.0.1:{}", free_port()), urls: Vec::new(), key: Some("cog_x".into()), key_file: None };
    let front = node(
        "stress-front",
        "charlie",
        vec![broken("alpha")],
        vec![role("main", &["alpha", "omega@alpha", "beta@bravo", "gamma@bazzite"])],
        vec![alpha, peer_of("bravo", &bravo), peer_of("bazzite", &bazzite)],
    )
    .await;

    let burst = futures_util::future::join_all((0..24).map(|_| front.chat("main", json!({})))).await;
    for resp in &burst {
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()["x-cogitator-host"], "bravo", "the first live link answers");
        assert_eq!(resp.headers()["x-cogitator-chain-position"], "3/4");
        assert_eq!(resp.headers()["x-cogitator-degraded"], "true");
    }

    bravo.finish().await;
    let after = futures_util::future::join_all((0..12).map(|_| front.chat("main", json!({})))).await;
    for resp in &after {
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()["x-cogitator-host"], "bazzite", "with bravo gone the last link answers");
        assert_eq!(resp.headers()["x-cogitator-chain-position"], "4/4");
    }

    bazzite.finish().await;
    let last = front.chat("main", json!({})).await;
    assert_eq!(last.status(), 503, "with every machine down the chain is exhausted");
    let body: Value = last.json().await.unwrap();
    assert_eq!(body["error"]["code"], "chain_exhausted");
    let message = body["error"]["message"].as_str().unwrap();
    for link in ["charlie/alpha", "alpha/omega", "bravo/beta", "bazzite/gamma"] {
        assert!(message.contains(link), "{link} missing from: {message}");
    }
    front.finish().await;
}

#[tokio::test]
async fn an_unknown_peer_is_not_found_and_a_forwarded_request_is_never_forwarded_again() {
    let far = node("fleet-far5", "far", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let near = node(
        "fleet-near5",
        "near",
        vec![broken("alpha")],
        vec![role("main", &["alpha", "beta@far"])],
        vec![peer_of("far", &far)],
    )
    .await;
    assert_eq!(near.chat("beta@nowhere", json!({})).await.status(), 404);

    // A request that already carries the forwarding header is served from local models only.
    let looped = near
        .client
        .post(format!("{}/v1/chat/completions", near.base))
        .bearer_auth(&near.infer)
        .header("x-cogitator-via", "another-machine")
        .json(&json!({"model": "main", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(looped.status(), 503);
    let body: Value = looped.json().await.unwrap();
    assert!(body["error"]["message"].as_str().unwrap().contains("already forwarded"));
    assert_eq!(Harness::state_of(&far.ledger().await, "beta"), "installed");
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn a_role_that_refuses_to_degrade_fails_rather_than_serving_a_different_model() {
    let far = node("fleet-far6", "far", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let dead = cogitator_core::config::PeerConfig {
        name: "dead".into(),
        url: format!("http://127.0.0.1:{}", free_port()),
        urls: Vec::new(),
        key: None,
        key_file: None,
    };
    let near = node(
        "fleet-near6",
        "near",
        vec![broken("alpha"), engine("gamma", 2000, 1, 600)],
        vec![
            refusing("strict", &["alpha", "gamma"]),
            role("lax", &["alpha", "gamma"]),
            // The same model on another machine is a failover, not a degrade.
            refusing("same", &["beta@dead", "beta@far"]),
        ],
        vec![dead, peer_of("far", &far)],
    )
    .await;

    let strict = near.chat("strict", json!({})).await;
    assert_eq!(strict.status(), 503);

    let lax = near.chat("lax", json!({})).await;
    assert_eq!(lax.status(), 200);
    assert_eq!(lax.headers()["x-cogitator-host"], "near");
    assert_eq!(lax.headers()["x-cogitator-chain-position"], "2/2");
    assert_eq!(lax.headers()["x-cogitator-degraded"], "true");

    let same = near.chat("same", json!({})).await;
    assert_eq!(same.status(), 200);
    assert_eq!(same.headers()["x-cogitator-host"], "far");
    assert_eq!(same.headers()["x-cogitator-chain-position"], "2/2");
    assert!(same.headers().get("x-cogitator-degraded").is_none());
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn an_audio_upload_is_forwarded_with_the_peers_name_for_the_model() {
    let far = node("fleet-far7", "far", vec![engine("whisper", 1500, 1, 600)], vec![role("listen", &["whisper"])], vec![]).await;
    let near = node("fleet-near7", "near", vec![], vec![], vec![peer_of("far", &far)]).await;
    let boundary = "XBOUNDARYX";
    let part = |disposition: &str, content: &str| format!("--{boundary}\r\n{disposition}\r\n\r\n{content}\r\n");
    let body = format!(
        "{}{}--{boundary}--\r\n",
        part("Content-Disposition: form-data; name=\"file\"; filename=\"a.wav\"", "RIFFfakeaudio"),
        part("Content-Disposition: form-data; name=\"model\"", "listen@far"),
    );
    let resp = near
        .client
        .post(format!("{}/v1/audio/transcriptions", near.base))
        .bearer_auth(&near.infer)
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-cogitator-host"], "far");
    assert_eq!(resp.headers()["x-cogitator-model"], "whisper");
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["text"], "hello from audio");
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn a_low_key_stays_low_when_its_work_is_forwarded_to_a_peer() {
    let far = node("fleet-far8", "far", vec![engine("a", 4000, 1, 600), engine("b", 4000, 1, 600)], vec![], vec![]).await;
    let near = node("fleet-near8", "near", vec![], vec![], vec![peer_of("far", &far)]).await;
    assert_eq!(far.chat("a", json!({})).await.status(), 200, "a holds the peer's memory");

    // The peer's key is a normal one, but the caller was low, so the peer must not evict a for it.
    let low = near.chat_as(&near.low, "b@far").await;
    assert_eq!(low.status(), 503);
    assert_eq!(Harness::state_of(&far.ledger().await, "a"), "ready", "a was left alone on the peer");

    let normal = near.chat("b@far", json!({})).await;
    assert_eq!(normal.status(), 200, "a normal caller may evict the idle a");

    // The header only lowers a class: sending it never raises one.
    let sneaky = far
        .client
        .post(format!("{}/v1/chat/completions", far.base))
        .bearer_auth(&far.low)
        .header("x-cogitator-class", "normal")
        .json(&json!({"model": "a", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(sneaky.status(), 503, "a low key stays low");
    near.finish().await;
    far.finish().await;
}

fn service(id: &str, mb: u64) -> EngineConfig {
    EngineConfig { resident: true, idle_ttl_secs: 1, ..engine(id, mb, 0, 1) }
}

async fn wait_for_state(h: &Harness, id: &str, want: &str, secs: u64) -> bool {
    for _ in 0..secs * 10 {
        if Harness::state_of(&h.ledger().await, id) == want {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn an_always_on_service_starts_by_itself_and_ignores_idle_yield_and_unload() {
    let h = start("resident", vec![service("guard", 500), engine("plain", 1000, 1, 1)]).await;
    assert!(wait_for_state(&h, "guard", "ready", 12).await, "the watchdog starts it with no request");
    assert_eq!(Harness::state_of(&h.ledger().await, "plain"), "installed", "a model engine still waits for a request");
    h.chat("plain", json!({})).await;
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    let l = h.ledger().await;
    assert_eq!(Harness::state_of(&l, "plain"), "installed", "an ordinary engine idles out");
    assert_eq!(Harness::state_of(&l, "guard"), "ready", "the service does not");
    let guard = l["models"].as_array().unwrap().iter().find(|m| m["id"] == "guard").unwrap().clone();
    assert_eq!(guard["resident"], true);
    assert!(guard.get("unloads_in_secs").is_none(), "no unload countdown for a service");

    let r = h.client.post(format!("{}/api/v1/yield", h.base)).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(Harness::state_of(&h.ledger().await, "guard"), "ready", "a yield leaves services alone");
    let r = h.client.post(format!("{}/api/v1/unload", h.base)).bearer_auth(&h.manage).json(&json!({"model": "guard"})).send().await.unwrap();
    assert_eq!(r.status(), 409);
    h.finish().await;
}

#[tokio::test]
async fn an_always_on_service_comes_back_after_it_dies() {
    let mut svc = service("guard", 500);
    svc.args.push("--crash-on-chat".into());
    let h = start("resident-crash", vec![svc]).await;
    assert!(wait_for_state(&h, "guard", "ready", 12).await);
    let r = h.chat("guard", json!({})).await;
    assert_eq!(r.status(), 502, "the engine exits mid-request");
    assert!(wait_for_state(&h, "guard", "ready", 20).await, "the watchdog starts it again");
    h.finish().await;
}

#[tokio::test]
async fn an_engine_answers_to_the_names_it_serves_and_gets_its_folder_and_environment() {
    let dir = std::env::temp_dir().join(format!("cog-cwd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut laya = engine("laya", 800, 1, 600);
    laya.serves = vec!["laya:*".into(), "jev".into()];
    laya.cwd = Some(dir.clone());
    laya.env.insert("FAKE_MARK".into(), "port-${PORT}".into());
    laya.passthrough = true;
    let port = laya.port;
    let h = start("serves", vec![laya, engine("other", 800, 1, 600)]).await;
    for name in ["laya:gcu_rubric", "laya:", "jev", "laya"] {
        let r = h.chat(name, json!({})).await;
        assert_eq!(r.status(), 200, "{name}");
        assert_eq!(r.headers()["x-cogitator-model"], "laya", "{name}");
    }
    assert_eq!(h.chat("layaX", json!({})).await.status(), 404, "a prefix needs its colon");
    assert_eq!(h.chat("unknown", json!({})).await.status(), 404);

    let who: Value = h
        .client
        .get(format!("{}/v1/cogitator/app/laya/whoami", h.base))
        .bearer_auth(&h.infer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(who["mark"], format!("port-{port}"));
    assert_eq!(std::fs::canonicalize(who["cwd"].as_str().unwrap()).unwrap(), std::fs::canonicalize(&dir).unwrap());
    h.finish().await;
}

#[tokio::test]
async fn the_app_route_reaches_an_engine_own_api_only_when_it_is_marked_passthrough() {
    let mut guard = service("guard", 100);
    guard.passthrough = true;
    let h = start("passthrough", vec![guard, engine("closed", 100, 1, 600)]).await;
    let r = h
        .client
        .post(format!("{}/v1/cogitator/app/guard/classify?mode=fast", h.base))
        .bearer_auth(&h.infer)
        .json(&json!({"text": "hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-model"], "guard");
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["label"], "safe");
    assert_eq!(body["query"], "mode=fast");
    assert_eq!(body["text"], "hello");

    let closed = h.client.post(format!("{}/v1/cogitator/app/closed/classify", h.base)).bearer_auth(&h.infer).json(&json!({})).send().await.unwrap();
    assert_eq!(closed.status(), 404, "an engine that is not marked is not reachable by path");
    let none = h.client.post(format!("{}/v1/cogitator/app/guard/classify", h.base)).json(&json!({})).send().await.unwrap();
    assert_eq!(none.status(), 401, "the app route needs a key like every other");
    h.finish().await;
}

#[tokio::test]
async fn an_elastic_engine_counts_for_nothing_on_the_ledger_and_steps_aside_for_the_next_member() {
    // 99999 MB would never fit; an elastic engine is not weighed. It reports busy, so a spread role skips it.
    let mut guest = engine("guest", 99_999, 1, 600);
    guest.elastic = true;
    guest.status_path = Some("/load".into());
    guest.args.push("--busy".into());
    let spare = engine("spare", 500, 1, 600);
    let pool = RoleConfig { spread: true, ..role("pool", &["guest", "spare"]) };
    let h = start_with("elastic", vec![guest, spare], vec![pool]).await;
    assert!(wait_for_state(&h, "guest", "ready", 12).await, "an elastic engine is always on");
    let capabilities: Value = h.client.get(format!("{}/v1/cogitator/capabilities", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert_eq!(capabilities["models"].as_array().unwrap().iter().find(|model| model["id"] == "guest").unwrap()["elastic"], true);
    let ledger = h.ledger().await;
    assert_eq!(ledger["used_mb"], 0, "an elastic engine weighs nothing");
    let r = h.chat("pool", json!({})).await;
    assert_eq!(r.status(), 200, "the busy guest is skipped");
    assert_eq!(r.headers()["x-cogitator-model"], "spare");
    assert_eq!(Harness::state_of(&h.ledger().await, "guest"), "ready", "stepping aside does not stop the engine");
    let mut seen = false;
    for _ in 0..120 {
        let models = h.ledger().await["models"].clone();
        if models.as_array().unwrap().iter().any(|m| m["id"] == "guest" && m["yielded"][0] == "video memory over 80%") {
            seen = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(seen, "the ledger view says why it stepped aside");
    h.finish().await;
}

#[tokio::test]
async fn an_elastic_guest_that_stepped_aside_for_video_memory_gets_idle_models_unloaded() {
    // The guest reports "video memory over 80%" for its first ten seconds. A request for it unloads the idle model that
    // holds the memory, waits for the guest to report ready, and then serves the request from the guest.
    let mut guest = engine("guest", 0, 1, 600);
    guest.elastic = true;
    guest.status_path = Some("/load".into());
    guest.args.extend(["--busy-secs".into(), "10".into()]);
    let incumbent = engine("incumbent", 4000, 1, 600);
    let h = start_with("elastic-room", vec![guest, incumbent], Vec::new()).await;
    assert!(wait_for_state(&h, "guest", "ready", 12).await, "an elastic engine is always on");
    assert_eq!(h.chat("incumbent", json!({})).await.status(), 200);
    assert_eq!(Harness::state_of(&h.ledger().await, "incumbent"), "ready", "the incumbent holds memory");
    let r = h.chat("guest", json!({})).await;
    assert_eq!(r.status(), 200, "the guest answers once the memory is free");
    assert_eq!(r.headers()["x-cogitator-model"], "guest");
    assert_ne!(Harness::state_of(&h.ledger().await, "incumbent"), "ready", "the incumbent was unloaded to make room");
    h.finish().await;
}

#[tokio::test]
async fn resident_watchdog_restarts_a_stuck_busy_engine_once_when_it_is_safe() {
    let gate_cfg = cogitator_core::config::GateConfig { notify: false, pressure_shed: false, ..Default::default() };
    let dial = Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, ..Default::default() }));
    let gate = Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial))));
    let mut guest = engine("guest", 0, 1, 600);
    guest.elastic = true;
    guest.status_path = Some("/load".into());
    guest.stuck_busy_secs = Some(1);
    // A CPU engine stays loaded through a pause, so the test can exercise the self-heal check itself.
    guest.args.extend(["--busy".into(), "--device".into(), "cpu".into()]);
    let h = start_node_gated("stuck-busy", "test", vec![guest], Vec::new(), Default::default(), Vec::new(), Some(gate.clone())).await;
    let pid = || h.manager.engine_procs().into_iter().find(|e| e.id == "guest").unwrap().pid;
    let model = |ledger: Value| ledger["models"][0].clone();
    let wait_for_busy = || async {
        tokio::time::timeout(Duration::from_secs(15), async {
            while h.manager.yield_reasons("guest").is_none() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    };
    assert!(wait_for_state(&h, "guest", "ready", 12).await);
    let initial_pid = pid();
    let before = model(h.ledger().await);
    assert_eq!(before["self_heals"], 0);
    assert!(before.get("self_healed_at").is_none());

    gate.pause(Duration::from_secs(60));
    wait_for_busy().await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(model(h.ledger().await)["self_heals"], 0, "the owner's pause prevents a restart");
    assert_eq!(pid(), initial_pid);

    let request = h.manager.ensure_loaded("guest", Class::Normal).await.unwrap();
    gate.resume();
    tokio::time::sleep(Duration::from_secs(11)).await;
    let busy = model(h.ledger().await);
    assert_eq!(busy["in_flight"], 1);
    assert_eq!(busy["self_heals"], 0, "an active lease prevents a restart");
    assert_eq!(pid(), initial_pid);

    let earliest = cogitator::usage::now_secs();
    drop(request);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let status = model(h.ledger().await);
            if status["self_heals"] == 1 && status["state"] == "ready" {
                let healed_at = status["self_healed_at"].as_u64().unwrap();
                assert!((earliest..=cogitator::usage::now_secs()).contains(&healed_at));
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the watchdog restarts the engine after the request finishes");
    let restarted_pid = pid();
    assert_ne!(restarted_pid, initial_pid);

    wait_for_busy().await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(model(h.ledger().await)["self_heals"], 1, "the cooldown prevents a second restart");
    assert_eq!(pid(), restarted_pid);
    h.finish().await;
}

#[tokio::test]
async fn an_elastic_engine_leaves_the_gpu_for_a_game_and_returns_after_it() {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, ..Default::default() }));
    let gate_cfg = cogitator_core::config::GateConfig { games: Vec::new(), game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial.clone()))));
    let mut guest = engine("guest", 0, 1, 600);
    guest.elastic = true;
    let mut cpu = engine("cpu-guest", 0, 1, 600);
    cpu.elastic = true;
    cpu.args.extend(["--device".into(), "cpu".into()]);
    let spare = engine("spare", 500, 1, 600);
    let mut sticky = engine("sticky", 0, 1, 600);
    sticky.elastic = true;
    sticky.stays_up = true;
    let h = start_node_gated("elastic-game", "test", vec![guest, cpu, spare, sticky], vec![role("pool", &["guest", "spare"])], Default::default(), Vec::new(), Some(gate)).await;
    assert!(wait_for_state(&h, "guest", "ready", 12).await, "an elastic engine is always on");
    assert!(wait_for_state(&h, "cpu-guest", "ready", 12).await);
    assert!(wait_for_state(&h, "sticky", "ready", 12).await);
    dial.lock().unwrap().games = vec!["a Steam game (AppId 1)".into()];
    assert!(wait_for_state(&h, "guest", "installed", 10).await, "a game stops the elastic engine");
    assert_eq!(Harness::state_of(&h.ledger().await, "sticky"), "ready", "an engine marked stays_up keeps answering through the game");
    assert_eq!(Harness::state_of(&h.ledger().await, "cpu-guest"), "ready", "a CPU engine has no GPU claim to give back");
    let r = h.chat("pool", json!({})).await;
    assert_eq!(r.status(), 200);
    assert_eq!(served_by(&r), "spare", "the next member serves while the game runs");
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "guest"), "installed", "the watchdog does not restart it during the game");
    dial.lock().unwrap().games.clear();
    assert!(wait_for_state(&h, "guest", "ready", 15).await, "it rejoins once the game has exited");
    assert_eq!(Harness::state_of(&h.ledger().await, "sticky"), "ready");
    h.finish().await;
}

#[tokio::test]
async fn a_stays_up_engine_starts_while_a_game_is_running() {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, games: vec!["a Steam game (AppId 1)".into()], ..Default::default() }));
    let gate_cfg = cogitator_core::config::GateConfig { games: Vec::new(), game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial))));
    let mut sticky = engine("sticky", 0, 1, 600);
    sticky.elastic = true;
    sticky.stays_up = true;
    let mut ordinary = engine("ordinary", 0, 1, 600);
    ordinary.elastic = true;
    let h = start_node_gated("elastic-stays-up", "test", vec![sticky, ordinary], Vec::new(), Default::default(), Vec::new(), Some(gate)).await;
    assert!(wait_for_state(&h, "sticky", "ready", 12).await, "the engine starts although a game is running");
    assert_ne!(Harness::state_of(&h.ledger().await, "ordinary"), "ready", "an ordinary elastic engine waits for the game to end");
    h.finish().await;
}

#[tokio::test]
async fn a_spread_role_sends_a_second_request_to_the_member_that_is_not_busy() {
    let pool = RoleConfig { spread: true, ..role("pool", &["a", "b"]) };
    let h = start_with("spread", vec![engine("a", 500, 1, 600), engine("b", 500, 1, 600)], vec![pool]).await;
    let first = h.chat("pool", json!({"sleep_ms": 700}));
    let second = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        h.chat("pool", json!({})).await
    };
    let (first, second) = tokio::join!(first, second);
    assert_eq!(first.headers()["x-cogitator-model"], "a", "the first member wins when everything is idle");
    assert_eq!(second.headers()["x-cogitator-model"], "b", "the next request goes to the idle one");
    let third = h.chat("pool", json!({})).await;
    assert_eq!(third.headers()["x-cogitator-model"], "a", "ties go back to the first member");
    h.finish().await;
}

#[tokio::test]
async fn a_role_named_like_an_engine_wins_and_a_served_name_follows_it() {
    let mut laya = engine("laya", 500, 1, 600);
    laya.serves = vec!["laya:*".into()];
    let backup = engine("backup", 500, 1, 600);
    let h = start_with("role-over-engine", vec![laya, backup], vec![role("laya", &["laya", "backup"])]).await;
    for name in ["laya", "laya:pilot"] {
        let r = h.chat(name, json!({})).await;
        assert_eq!(r.status(), 200, "{name}");
        assert_eq!(r.headers()["x-cogitator-chain-position"], "1/2", "{name} is served through the role");
    }
    h.finish().await;
}

#[tokio::test]
async fn an_engine_with_an_upstream_model_receives_that_name_instead_of_the_one_asked_for() {
    let mut apple = engine("apple-foundation", 500, 1, 600);
    apple.upstream_model = Some("system".into());
    let h = start_with("upstream-model", vec![apple], vec![]).await;
    let r = h.chat("apple-foundation", json!({})).await;
    assert_eq!(r.status(), 200);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["model"], "system", "the engine sees its own model name");
    h.finish().await;
}

#[tokio::test]
async fn a_settings_file_reaches_the_engine_and_the_env_table_wins_over_it() {
    let dir = std::env::temp_dir().join(format!("cog-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("first.vars");
    let second = dir.join("second.vars");
    std::fs::write(&first, "# defaults\nFAKE_MARK=from-first\nnot a pair\n").unwrap();
    std::fs::write(&second, "FAKE_MARK = from-second  \n").unwrap();
    let mut svc = engine("filed", 500, 1, 600);
    svc.passthrough = true;
    svc.env_files = vec![dir.join("missing.vars"), first, second.clone()];
    let mut over = engine("over", 500, 1, 600);
    over.passthrough = true;
    over.env_files = vec![second];
    over.env.insert("FAKE_MARK".into(), "from-table".into());
    let h = start("settings-files", vec![svc, over]).await;
    for (id, want) in [("filed", "from-second"), ("over", "from-table")] {
        let who: Value = h.client.get(format!("{}/v1/cogitator/app/{id}/whoami", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
        assert_eq!(who["mark"], want, "{id}");
    }
    h.finish().await;
}

#[tokio::test]
async fn a_peer_lists_only_its_own_models_so_names_never_nest() {
    let far = node("fleet-nest-far", "far", vec![engine("beta", 2000, 1, 600)], vec![], vec![]).await;
    let mid = node("fleet-nest-mid", "mid", vec![engine("gamma", 2000, 1, 600)], vec![], vec![peer_of("far", &far)]).await;
    wait_for_peer_models(&mid, "beta@far").await;
    // `near` starts after `mid` has heard from `far`, so its first poll would see `beta@far@mid` if `mid` passed it on.
    let near = node("fleet-nest-near", "near", vec![], vec![], vec![peer_of("mid", &mid)]).await;
    wait_for_peer_models(&near, "gamma@mid").await;
    let v: Value = near.client.get(format!("{}/v1/models", near.base)).bearer_auth(&near.infer).send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = v["data"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert!(ids.iter().all(|id| id.matches('@').count() <= 1), "nested names: {ids:?}");
    // A person asking `mid` directly still sees what `mid` knows about `far`.
    let direct: Value = mid.client.get(format!("{}/v1/models", mid.base)).bearer_auth(&mid.infer).send().await.unwrap().json().await.unwrap();
    assert!(direct["data"].as_array().unwrap().iter().any(|m| m["id"] == "beta@far"));
    near.finish().await;
    mid.finish().await;
    far.finish().await;
}

/// Sensors a test moves by hand.
struct Dial(std::sync::Arc<std::sync::Mutex<cogitator::gate::Sample>>);

impl cogitator::gate::Sensors for Dial {
    fn sample(&self, _games: &[String]) -> cogitator::gate::Sample {
        self.0.lock().unwrap().clone()
    }
}

/// A node whose `heavy` engine is gated and whose `light` engine is not, in one role, with the sensors in the test's hands.
async fn gated_node(tag: &str) -> (Harness, std::sync::Arc<std::sync::Mutex<cogitator::gate::Sample>>) {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, ..Default::default() }));
    let gate_cfg = cogitator_core::config::GateConfig { idle_secs: 300, vram_headroom_mb: 0, games: vec!["Game.exe".into()], game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial.clone()))));
    let mut heavy = engine("heavy", 2000, 1, 600);
    heavy.gated = true;
    let light = engine("light", 500, 1, 600);
    let h = start_node_gated(tag, "test", vec![heavy, light], vec![role("work", &["heavy", "light"])], Default::default(), Vec::new(), Some(gate)).await;
    (h, dial)
}

fn served_by(resp: &reqwest::Response) -> String {
    resp.headers().get("x-cogitator-model").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()
}

fn pressure_config() -> cogitator_core::config::GateConfig {
    cogitator_core::config::GateConfig { pressure_hold_secs: 0, pressure_clear_secs: 2, vram_headroom_mb: 1000, game_holdoff_secs: 0, notify: false, ..Default::default() }
}

async fn pressure_node(
    tag: &str,
    cfg: cogitator_core::config::GateConfig,
    engines: Vec<EngineConfig>,
    roles: Vec<RoleConfig>,
) -> (Harness, std::sync::Arc<std::sync::Mutex<cogitator::gate::Sample>>) {
    let (gate, dial) = pressure_gate(cfg);
    let h = start_node_gated(tag, "test", engines, roles, Default::default(), Vec::new(), Some(gate)).await;
    (h, dial)
}

fn pressure_gate(
    cfg: cogitator_core::config::GateConfig,
) -> (std::sync::Arc<cogitator::gate::Gate>, std::sync::Arc<std::sync::Mutex<cogitator::gate::Sample>>) {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample {
        idle_secs: 900,
        vram_total_mb: Some(16000),
        vram_free_mb: Some(15000),
        vram_cogitator_mb: Some(1000),
        ..Default::default()
    }));
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(cfg, Box::new(Dial(dial.clone()))));
    (gate, dial)
}

async fn pressure_view(h: &Harness) -> Value {
    let response = h.client.get(format!("{}/v1/cogitator/gate", h.base)).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.json::<Value>().await.unwrap()["pressure"].clone()
}

#[tokio::test]
async fn pressure_sheds_an_idle_resident_and_the_watchdog_waits_for_clear_readings() {
    let (h, dial) = pressure_node("pressure-resident", pressure_config(), vec![service("resident", 4000)], vec![]).await;
    assert!(wait_for_state(&h, "resident", "ready", 10).await);
    dial.lock().unwrap().vram_free_mb = Some(2000);
    assert!(wait_for_state(&h, "resident", "installed", 8).await);
    let pressure = pressure_view(&h).await;
    assert_eq!(pressure["active"], true);
    assert_eq!(pressure["external_mb"], 13000);
    assert_eq!(pressure["budget_mb"], 2000);
    assert_eq!(pressure["loaded_mb"], 0);
    assert_eq!(pressure["shedding"], json!(["resident"]));
    assert_eq!(pressure["draining"], json!([]));
    assert!(pressure["since_secs"].is_u64());
    dial.lock().unwrap().vram_free_mb = Some(15000);
    assert_eq!(h.chat("resident", json!({})).await.status(), 503);
    assert!(!h.manager.is_loaded("resident"));
    assert!(wait_for_state(&h, "resident", "ready", 12).await);
    assert_eq!(pressure_view(&h).await["active"], false);
    h.finish().await;
}

#[tokio::test]
async fn pressure_drains_a_busy_engine_and_chain_requests_use_the_next_member() {
    let (h, dial) = pressure_node("pressure-drain", pressure_config(), vec![engine("heavy", 4000, 1, 600), engine("light", 0, 1, 600)], vec![role("work", &["heavy", "light"])]).await;
    let running = slow_chat(&h, &h.infer, "heavy", 6500);
    wait_for_model(&h, "heavy", false, 1).await;
    dial.lock().unwrap().vram_free_mb = Some(2000);
    wait_for_model(&h, "heavy", true, 1).await;
    assert_eq!(pressure_view(&h).await["draining"], json!(["heavy"]));
    let next = h.chat("work", json!({})).await;
    assert_eq!(next.status(), 200);
    assert_eq!(next.headers()["x-cogitator-host"], "test");
    assert_eq!(next.headers()["x-cogitator-model"], "light");
    assert_eq!(next.headers()["x-cogitator-chain-position"], "2/2");
    let finished = running.await.unwrap();
    assert_eq!(finished.status(), 200);
    assert_eq!(finished.headers()["x-cogitator-model"], "heavy");
    assert!(wait_for_state(&h, "heavy", "installed", 5).await);
    let refused = h.chat("heavy", json!({})).await;
    assert_eq!(refused.status(), 503);
    assert_eq!(refused.json::<Value>().await.unwrap()["error"]["code"], "gate_closed");
    let next = h.chat("work", json!({})).await;
    assert_eq!(next.status(), 200);
    assert_eq!(next.headers()["x-cogitator-host"], "test");
    assert_eq!(next.headers()["x-cogitator-model"], "light");
    assert_eq!(next.headers()["x-cogitator-chain-position"], "2/2");
    h.finish().await;
}

#[tokio::test]
async fn pressure_drain_timeout_uses_the_existing_preempted_response() {
    let cfg = cogitator_core::config::GateConfig { pressure_drain_secs: 1, ..pressure_config() };
    let (h, dial) = pressure_node("pressure-timeout", cfg, vec![engine("heavy", 4000, 1, 600)], vec![]).await;
    let running = slow_chat(&h, &h.infer, "heavy", 10000);
    wait_for_model(&h, "heavy", false, 1).await;
    dial.lock().unwrap().vram_free_mb = Some(2000);
    wait_for_model(&h, "heavy", true, 1).await;
    assert_preempted(running.await.unwrap()).await;
    assert!(wait_for_state(&h, "heavy", "installed", 5).await);
    h.finish().await;
}

#[tokio::test]
async fn pressure_leaves_pinned_cpu_and_zero_cost_engines_loaded() {
    let mut pinned = engine("pinned", 2000, 1, 600);
    pinned.pinned = true;
    pinned.gated = true;
    let mut cpu = engine("cpu", 1000, 1, 600);
    cpu.args.extend(["-ngl".into(), "0".into()]);
    let (h, dial) = pressure_node("pressure-protected", pressure_config(), vec![pinned, cpu, engine("free", 0, 1, 600), engine("victim", 3000, 1, 600)], vec![]).await;
    for id in ["pinned", "cpu", "free", "victim"] {
        drop(h.manager.ensure_loaded(id, Class::Normal).await.unwrap());
    }
    dial.lock().unwrap().vram_free_mb = Some(2000);
    assert!(wait_for_state(&h, "victim", "installed", 8).await);
    for id in ["pinned", "cpu", "free"] {
        assert!(h.manager.is_loaded(id), "{id} stays loaded");
    }
    assert_eq!(pressure_view(&h).await["shedding"], json!(["victim"]));
    let paused = h.client.post(format!("{}/api/v1/gate/pause", h.base)).bearer_auth(&h.manage).json(&json!({"minutes": 1})).send().await.unwrap();
    assert_eq!(paused.status(), 200);
    assert!(h.manager.is_loaded("pinned"), "an owner pause also respects pressure pinning");
    h.finish().await;
}

#[tokio::test]
async fn pressure_spikes_shorter_than_the_hold_do_not_shed() {
    let cfg = cogitator_core::config::GateConfig { pressure_hold_secs: 5, ..pressure_config() };
    let (h, dial) = pressure_node("pressure-spike", cfg, vec![engine("heavy", 4000, 1, 600)], vec![]).await;
    drop(h.manager.ensure_loaded("heavy", Class::Normal).await.unwrap());
    dial.lock().unwrap().vram_free_mb = Some(2000);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let pressure = pressure_view(&h).await;
    assert_eq!(pressure["active"], false);
    assert!(pressure["since_secs"].is_u64(), "the spike was observed during the hold interval");
    assert!(h.manager.is_loaded("heavy"));
    dial.lock().unwrap().vram_free_mb = Some(15000);
    tokio::time::sleep(Duration::from_millis(4200)).await;
    assert_eq!(pressure_view(&h).await["active"], false);
    assert!(h.manager.is_loaded("heavy"));
    h.finish().await;
}

#[tokio::test]
async fn pressure_shedding_can_be_disabled_without_changing_the_old_gate() {
    let cfg = cogitator_core::config::GateConfig { pressure_shed: false, ..pressure_config() };
    let mut gated = engine("gated", 2000, 1, 600);
    gated.gated = true;
    let (h, dial) = pressure_node("pressure-disabled", cfg, vec![service("resident", 4000), gated], vec![]).await;
    for id in ["resident", "gated"] {
        drop(h.manager.ensure_loaded(id, Class::Normal).await.unwrap());
    }
    dial.lock().unwrap().vram_free_mb = Some(2000);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(pressure_view(&h).await["active"], false);
    assert!(h.manager.is_loaded("resident"));
    assert!(h.manager.is_loaded("gated"));
    dial.lock().unwrap().games = vec!["Game.exe".into()];
    assert!(wait_for_state(&h, "gated", "installed", 8).await);
    assert!(h.manager.is_loaded("resident"));
    h.finish().await;
}

#[tokio::test]
async fn a_game_still_unloads_idle_gated_engines_at_once_with_pressure_shedding_on() {
    // Plenty of free memory and a long hold: only the game, not the memory budget, can be why the engine goes.
    let cfg = cogitator_core::config::GateConfig { games: vec!["Game.exe".into()], pressure_hold_secs: 600, ..pressure_config() };
    let mut gated = engine("gated", 2000, 1, 600);
    gated.gated = true;
    let (h, dial) = pressure_node("pressure-game", cfg, vec![gated], vec![]).await;
    drop(h.manager.ensure_loaded("gated", Class::Normal).await.unwrap());
    assert!(h.manager.is_loaded("gated"));
    dial.lock().unwrap().games = vec!["Game.exe".into()];
    assert!(wait_for_state(&h, "gated", "installed", 8).await);
    h.finish().await;
}

#[tokio::test]
async fn pressure_proactively_asks_outsiders_to_yield_once_per_url() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let asked = std::sync::Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/yield", listener.local_addr().unwrap());
    let count = asked.clone();
    let router = axum::Router::new().route("/yield", axum::routing::post(move || {
        let count = count.clone();
        async move { count.fetch_add(1, Ordering::SeqCst); axum::http::StatusCode::OK }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let cfg = cogitator_core::config::GateConfig { yield_urls: vec![url.clone(), url], ..pressure_config() };
    let (h, dial) = pressure_node("pressure-proactive-yield", cfg, vec![engine("heavy", 4000, 1, 600)], vec![]).await;
    drop(h.manager.ensure_loaded("heavy", Class::Normal).await.unwrap());
    dial.lock().unwrap().vram_free_mb = Some(2000);
    assert!(wait_for_state(&h, "heavy", "installed", 8).await);
    tokio::time::timeout(Duration::from_secs(3), async {
        while asked.load(Ordering::SeqCst) == 0 { tokio::time::sleep(Duration::from_millis(10)).await; }
    }).await.unwrap();
    assert_eq!(h.chat_as(&h.low, "heavy").await.status(), 503);
    assert_eq!(h.chat("heavy", json!({})).await.status(), 503);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    h.finish().await;
    server.abort();
}

#[tokio::test]
async fn pressure_keeps_normal_idle_swaps_available_when_the_memory_is_not_under_pressure() {
    let (h, dial) = pressure_node("pressure-swap", pressure_config(), vec![engine("old", 4000, 1, 600), engine("new", 4000, 1, 600)], vec![]).await;
    drop(h.manager.ensure_loaded("old", Class::Normal).await.unwrap());
    {
        let mut sample = dial.lock().unwrap();
        sample.vram_free_mb = Some(3000);
        sample.vram_cogitator_mb = Some(4000);
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(h.chat("new", json!({})).await.status(), 200);
    assert!(!h.manager.is_loaded("old"));
    assert!(h.manager.is_loaded("new"));
    assert_eq!(pressure_view(&h).await["active"], false);
    h.finish().await;
}

#[tokio::test]
async fn pressure_keeps_interactive_preemption_available_when_memory_is_not_under_pressure() {
    let (h, dial) = pressure_node("pressure-interactive", pressure_config(), vec![engine("old", 4000, 1, 600), engine("new", 4000, 1, 600)], vec![]).await;
    let old = h.manager.ensure_loaded("old", Class::Normal).await.unwrap();
    {
        let mut sample = dial.lock().unwrap();
        sample.vram_free_mb = Some(3000);
        sample.vram_cogitator_mb = Some(4000);
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let new = h.manager.ensure_loaded("new", Class::Interactive).await.unwrap();
    assert!(old.is_preempted());
    assert!(h.manager.is_loaded("new"));
    assert_eq!(pressure_view(&h).await["active"], false);
    drop((old, new));
    h.finish().await;
}

#[tokio::test]
async fn pressure_sheds_only_the_needed_victims_in_the_existing_order() {
    let (h, dial) = pressure_node("pressure-order", pressure_config(), vec![warm("warm", 1000), engine("important", 1000, 0, 600), engine("old", 2000, 5, 600), engine("new", 2000, 5, 600)], vec![]).await;
    for id in ["warm", "important", "old", "new"] {
        drop(h.manager.ensure_loaded(id, Class::Normal).await.unwrap());
    }
    dial.lock().unwrap().vram_free_mb = Some(4000);
    assert!(wait_for_state(&h, "old", "installed", 8).await);
    assert_eq!(pressure_view(&h).await["shedding"], json!(["old"]));
    for id in ["warm", "important", "new"] {
        assert!(h.manager.is_loaded(id), "{id} stays loaded once the budget fits");
    }
    h.finish().await;
}

#[tokio::test]
async fn pressure_sheds_only_the_headroom_shortfall_with_ledger_fallback() {
    let (h, dial) = pressure_node("pressure-headroom", pressure_config(), vec![engine("old", 2000, 5, 600), engine("new", 2000, 1, 600)], vec![]).await;
    for id in ["old", "new"] {
        drop(h.manager.ensure_loaded(id, Class::Normal).await.unwrap());
    }
    {
        let mut sample = dial.lock().unwrap();
        sample.vram_free_mb = Some(500);
        sample.vram_cogitator_mb = None;
    }
    assert!(wait_for_state(&h, "old", "installed", 8).await);
    dial.lock().unwrap().vram_free_mb = Some(2500);
    assert_eq!(pressure_view(&h).await["shedding"], json!(["old"]));
    assert!(h.manager.is_loaded("new"));
    h.finish().await;
}

#[tokio::test]
async fn pressure_holds_the_warm_keeper_until_memory_has_stayed_clear() {
    let (h, dial) = pressure_node("pressure-warm", pressure_config(), vec![warm("warm", 4000)], vec![]).await;
    assert!(wait_for_state(&h, "warm", "ready", 10).await);
    dial.lock().unwrap().vram_free_mb = Some(2000);
    assert!(wait_for_state(&h, "warm", "installed", 8).await);
    dial.lock().unwrap().vram_free_mb = Some(15000);
    assert_eq!(h.chat_as(&h.low, "warm").await.status(), 503);
    assert!(wait_for_state(&h, "warm", "ready", 12).await);
    assert_eq!(pressure_view(&h).await["active"], false);
    h.finish().await;
}

#[tokio::test]
async fn background_work_leaves_a_gated_engine_alone_while_a_person_is_present_and_uses_it_when_they_are_away() {
    let (h, dial) = gated_node("gate-background").await;
    dial.lock().unwrap().idle_secs = 5;
    let resp = h.chat_as(&h.low, "work").await;
    assert_eq!(resp.status(), 200);
    assert_eq!(served_by(&resp), "light", "the next member serves while someone is at the keyboard");
    assert_eq!(Harness::state_of(&h.ledger().await, "heavy"), "installed", "the gated engine was never started");

    dial.lock().unwrap().idle_secs = 900;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let resp = h.chat_as(&h.low, "work").await;
    assert_eq!(served_by(&resp), "heavy", "after enough quiet the gated engine loads for background work");
}

#[tokio::test]
async fn a_trickle_of_background_work_cannot_keep_a_loaded_gated_engine_alive_but_interactive_work_can_use_it() {
    let (h, dial) = gated_node("gate-keepalive").await;
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "heavy");
    dial.lock().unwrap().idle_secs = 5;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "heavy"), "ready", "leaving it loaded is the rule");
    assert_eq!(served_by(&h.chat_as(&h.low, "work").await), "light", "background work skips a loaded gated engine");
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "heavy", "interactive work may still use it");
}

#[tokio::test]
async fn a_running_game_closes_the_gate_to_everyone_and_unloads_the_idle_gated_engine() {
    let (h, dial) = gated_node("gate-game").await;
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "heavy");
    dial.lock().unwrap().games = vec!["Game.exe".into()];
    assert!(wait_for_state(&h, "heavy", "installed", 8).await, "the watcher frees the engine when a game starts");
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "light", "even an interactive request goes to the next member");
    let gate: Value = h.client.get(format!("{}/api/v1/gate", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(gate["enabled"], true);
    assert_eq!(gate["open_for_interactive"], false);
    assert!(gate["reasons"][0].as_str().unwrap().contains("Game.exe"));
}

#[tokio::test]
async fn the_governor_tells_a_batch_worker_to_go_on_wait_or_stop_as_the_machine_changes() {
    let (h, dial) = gated_node("gate-governor").await;
    let ask = |query: &'static str| {
        let h = &h;
        async move {
            let resp = h.client.get(format!("{}/v1/cogitator/governor?{query}", h.base)).bearer_auth(&h.infer).send().await.unwrap();
            (resp.status().as_u16(), resp.json::<Value>().await.unwrap())
        }
    };
    let (status, quiet) = ask("class=embed").await;
    assert_eq!((status, quiet["answer"].as_str(), quiet["class"].as_str()), (200, Some("proceed"), Some("embed")));

    dial.lock().unwrap().idle_secs = 100;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_, present) = ask("class=vector-index").await;
    assert_eq!(present["answer"], "defer");
    assert_eq!(present["retry_after_secs"], 200);
    assert_eq!(ask("class=embed&interactive=true").await.1["answer"], "proceed", "a person waiting on a search is never held for their own presence");

    dial.lock().unwrap().games = vec!["Game.exe".into()];
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_, game) = ask("class=derive&interactive=true").await;
    assert_eq!(game["answer"], "stop");
    assert!(game["reasons"][0].as_str().unwrap().contains("Game.exe"));

    assert_eq!(ask("class=thumbnail").await.0, 400);
    let denied = h.client.get(format!("{}/v1/cogitator/governor?class=embed", h.base)).send().await.unwrap();
    assert_eq!(denied.status(), 401);
}

#[tokio::test]
async fn a_node_with_no_gate_always_says_proceed() {
    let h = start("governor-ungated", vec![engine("only", 500, 1, 600)]).await;
    let doc: Value = h.client.get(format!("{}/v1/cogitator/governor?class=embed", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert_eq!(doc["answer"], "proceed");
}

#[tokio::test]
async fn a_machine_with_a_game_running_leaves_the_peer_roster_and_returns_when_the_game_exits() {
    let (h, dial) = gated_node("gate-roster").await;
    let models = |via: bool| {
        let mut req = h.client.get(format!("{}/v1/models", h.base)).bearer_auth(&h.infer);
        if via {
            req = req.header("x-cogitator-via", "another-machine");
        }
        async move { req.send().await.unwrap() }
    };
    assert_eq!(models(true).await.status(), 200, "a quiet machine is on the roster");

    dial.lock().unwrap().games = vec!["Game.exe".into()];
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let gone = models(true).await;
    assert_eq!(gone.status(), 503, "a peer's poll is refused while a game runs");
    assert_eq!(gone.headers().get("x-cogitator-error").and_then(|v| v.to_str().ok()), Some("yielding"));
    assert_eq!(models(false).await.status(), 200, "the owner's own clients still see the models");

    dial.lock().unwrap().games.clear();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(models(true).await.status(), 200, "the machine rejoins once the game exits");
    h.finish().await;
}

#[tokio::test]
async fn pausing_the_gate_by_hand_frees_the_gpu_until_it_is_resumed() {
    let (h, _dial) = gated_node("gate-pause").await;
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "heavy");
    let post = |path: &'static str, key: String, body: Value| {
        let (client, url) = (h.client.clone(), format!("{}{path}", h.base));
        async move { client.post(url).bearer_auth(key).json(&body).send().await.unwrap() }
    };
    assert_eq!(post("/api/v1/gate/pause", h.infer.clone(), json!({"minutes": 30})).await.status(), 403, "pausing is for the owner");

    let paused: Value = post("/api/v1/gate/pause", h.manage.clone(), json!({"minutes": 30})).await.json().await.unwrap();
    assert!(paused["paused_secs"].as_u64().unwrap() > 1790);
    assert_eq!(paused["unloaded"][0], "heavy", "the idle gated engine is freed at once");
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "light", "even an interactive request goes to the next member");
    let gate: Value = h.client.get(format!("{}/api/v1/gate", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(gate["open_for_interactive"], false);
    assert!(gate["reasons"][0].as_str().unwrap().contains("paused by the owner"));
    assert!(gate["paused_secs"].as_u64().is_some());

    assert_eq!(post("/api/v1/gate/resume", h.manage.clone(), json!({})).await.status(), 200);
    assert_eq!(served_by(&h.chat_as(&h.infer, "work").await), "heavy", "the gate is open again");
    h.finish().await;
}

#[tokio::test]
async fn the_tray_reads_the_fleet_and_pauses_the_gate_through_the_api_like_any_client() {
    use cogitator::tray_link::{Action, Config, Fault, Link, Shared};
    let (h, _dial) = gated_node("tray-link").await;
    let config = Config { urls: vec!["http://127.0.0.1:1".to_string(), h.base.clone()], access_id: String::new() };
    let link = std::sync::Arc::new(Link::new(config.clone(), h.manage.clone(), None));

    // The first address is dead; the second answers, and the picture carries the gateway's own ledger.
    let (url, inputs) = link.probe().await.unwrap();
    assert_eq!(url, h.base);
    assert!(inputs.has_gate && inputs.paused_secs.is_none() && inputs.budget_mb > 0);

    let shared = std::sync::Arc::new(std::sync::Mutex::new(Shared::default()));
    let watch = tokio::spawn(link.clone().watch(shared.clone()));
    let paused = |want: bool| {
        let shared = shared.clone();
        async move {
            for _ in 0..60 {
                if shared.lock().unwrap().inputs.paused_secs.is_some() == want && shared.lock().unwrap().inputs.offline.is_none() {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            false
        }
    };
    assert!(paused(false).await, "the watcher connects");
    link.act(&h.base, Action::PauseGate(30)).await.unwrap();
    assert!(paused(true).await, "the pause shows up in the picture within a few seconds");
    link.act(&h.base, Action::ResumeGate).await.unwrap();
    assert!(paused(false).await);
    link.act(&h.base, Action::FreeGpu).await.unwrap();
    watch.abort();

    // A key the gateway refuses is named as the key, and a gateway that is not there as unreachable.
    let wrong = Link::new(Config { urls: vec![h.base.clone()], access_id: String::new() }, "not-a-key".to_string(), None);
    assert_eq!(wrong.probe().await.unwrap_err(), Fault::Key);
    let nowhere = Link::new(Config { urls: vec!["http://127.0.0.1:1".to_string()], access_id: String::new() }, h.manage.clone(), None);
    assert!(matches!(nowhere.probe().await.unwrap_err(), Fault::Unreachable(_)));
    h.finish().await;
}

#[tokio::test]
async fn a_machine_with_no_gate_has_nothing_to_pause() {
    let h = start("no-gate-pause", vec![engine("a", 2000, 1, 600)]).await;
    let r = h.client.post(format!("{}/api/v1/gate/pause", h.base)).bearer_auth(&h.manage).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 409);
    h.finish().await;
}

#[tokio::test]
async fn when_nothing_else_can_serve_a_closed_gate_answers_503_with_the_reason() {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 1, ..Default::default() }));
    let gate_cfg = cogitator_core::config::GateConfig { idle_secs: 300, vram_headroom_mb: 0, games: Vec::new(), game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial))));
    let mut only = engine("only", 1000, 1, 600);
    only.gated = true;
    let h = start_node_gated("gate-503", "test", vec![only], Vec::new(), Default::default(), Vec::new(), Some(gate)).await;
    let resp = h.chat_as(&h.low, "only").await;
    assert_eq!(resp.status(), 503);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["code"], "gate_closed");
}

fn warm(id: &str, mb: u64) -> EngineConfig {
    EngineConfig { warm: true, ..engine(id, mb, 0, 1) }
}

#[tokio::test]
async fn a_warm_engine_stays_loaded_yields_to_a_hefty_newcomer_and_comes_back() {
    let h = start("warm-evict", vec![warm("humanizer", 3000), engine("big", 6000, 5, 2)]).await;
    assert!(wait_for_state(&h, "humanizer", "ready", 12).await, "the keeper loads it with no request");
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    let l = h.ledger().await;
    assert_eq!(Harness::state_of(&l, "humanizer"), "ready", "a warm engine does not idle out");
    let m = l["models"].as_array().unwrap().iter().find(|m| m["id"] == "humanizer").unwrap().clone();
    assert_eq!(m["warm"], true);
    assert!(m.get("unloads_in_secs").is_none() || m["unloads_in_secs"].is_null() || m["unloads_in_secs"].as_u64().is_some());

    // Priority 5 is far less important than the warm engine at 0, and it still has to give way.
    assert_eq!(h.chat("big", json!({})).await.status(), 200);
    assert_eq!(Harness::state_of(&h.ledger().await, "humanizer"), "installed", "the newcomer took the memory");
    // The newcomer idles out, and the keeper loads the warm engine again by itself.
    assert!(wait_for_state(&h, "humanizer", "ready", 20).await, "the warm engine returns once the memory is free");
    h.finish().await;
}

#[tokio::test]
async fn a_call_reloads_an_evicted_warm_engine_and_a_manual_unload_holds_the_keeper_off() {
    let h = start("warm-hold", vec![warm("humanizer", 3000)]).await;
    assert!(wait_for_state(&h, "humanizer", "ready", 12).await);
    let r = h.client.post(format!("{}/api/v1/unload", h.base)).bearer_auth(&h.manage).json(&json!({"model": "humanizer"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    tokio::time::sleep(std::time::Duration::from_millis(6500)).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "humanizer"), "installed", "the keeper leaves a hand-unloaded engine alone");
    assert_eq!(h.chat("humanizer", json!({})).await.status(), 200, "any call spins it back up");
    assert_eq!(Harness::state_of(&h.ledger().await, "humanizer"), "ready");
    h.finish().await;
}

#[tokio::test]
async fn a_warm_gated_engine_loads_while_a_person_is_present_but_a_game_unloads_it_and_holds_it_off() {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 5, ..Default::default() }));
    let gate_cfg = cogitator_core::config::GateConfig { idle_secs: 300, vram_headroom_mb: 0, games: vec!["Game.exe".into()], game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial.clone()))));
    let mut humanizer = warm("humanizer", 2000);
    humanizer.gated = true;
    let h = start_node_gated("gate-warm", "test", vec![humanizer], Vec::new(), Default::default(), Vec::new(), Some(gate)).await;
    assert!(wait_for_state(&h, "humanizer", "ready", 12).await, "someone is at the keyboard and the warm engine still loads");
    dial.lock().unwrap().games = vec!["Game.exe".into()];
    assert!(wait_for_state(&h, "humanizer", "installed", 8).await, "a game takes the memory");
    tokio::time::sleep(std::time::Duration::from_millis(6500)).await;
    assert_eq!(Harness::state_of(&h.ledger().await, "humanizer"), "installed", "the keeper stays off while the game runs");
    dial.lock().unwrap().games = Vec::new();
    assert!(wait_for_state(&h, "humanizer", "ready", 15).await, "it comes back when the game ends");
    h.finish().await;
}

#[tokio::test]
async fn a_load_that_the_card_cannot_hold_evicts_an_idle_warm_engine_even_when_the_ledger_has_room() {
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, vram_free_mb: Some(9000), ..Default::default() }));
    let gate_cfg = cogitator_core::config::GateConfig { idle_secs: 300, vram_headroom_mb: 1000, games: Vec::new(), game_holdoff_secs: 0, notify: false, yield_urls: Vec::new(), pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial.clone()))));
    let mut keeper = warm("keeper", 4000);
    keeper.gated = true;
    let mut newcomer = engine("newcomer", 3000, 1, 600);
    newcomer.gated = true;
    let h = start_node_gated("gate-measured", "test", vec![keeper, newcomer], Vec::new(), Default::default(), Vec::new(), Some(gate)).await;
    assert!(wait_for_state(&h, "keeper", "ready", 12).await);
    // Free VRAM stays above the watcher's headroom threshold so the request must evict the keeper itself.
    dial.lock().unwrap().vram_free_mb = Some(1500);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    assert_eq!(h.chat("newcomer", json!({})).await.status(), 200);
    assert_eq!(Harness::state_of(&h.ledger().await, "keeper"), "installed", "the warm engine made room the ledger did not know it needed");
    h.finish().await;
}

#[tokio::test]
async fn a_server_outside_cogitator_is_asked_to_free_video_memory_before_a_load_is_refused() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dial = std::sync::Arc::new(std::sync::Mutex::new(cogitator::gate::Sample { idle_secs: 900, vram_free_mb: Some(500), ..Default::default() }));
    // A stand-in for a Laya server: asked to yield, it frees the memory it held and answers 200.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/yield", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let (dial, asked) = (dial.clone(), asked.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                dial.lock().unwrap().vram_free_mb = Some(9000);
                let _ = sock.write_all(b"HTTP/1.1 200 OK
content-length: 0
connection: close

").await;
            }
        });
    }
    let gate_cfg = cogitator_core::config::GateConfig { idle_secs: 300, vram_headroom_mb: 1000, games: Vec::new(), game_holdoff_secs: 0, notify: false, yield_urls: vec![url], pressure_shed: false, ..Default::default() };
    let gate = std::sync::Arc::new(cogitator::gate::Gate::with_sensors(gate_cfg, Box::new(Dial(dial.clone()))));
    let mut newcomer = engine("newcomer", 3000, 1, 600);
    newcomer.gated = true;
    let h = start_node_gated("gate-yield", "test", vec![newcomer], Vec::new(), Default::default(), Vec::new(), Some(gate)).await;
    assert_eq!(h.chat("newcomer", json!({})).await.status(), 200, "the card had 500 MB free until the outside server was asked");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    h.finish().await;
}

#[tokio::test]
async fn an_engine_that_rejects_a_field_is_skipped_for_requests_that_carry_it() {
    let mut picky = engine("picky", 1000, 1, 600);
    picky.rejects = vec!["response_format".into()];
    let h = start_with("rejects", vec![picky, engine("plain", 1000, 1, 600)], vec![role("summarize", &["picky", "plain"])]).await;

    let schema = json!({"response_format": {"type": "json_schema", "json_schema": {"name": "x", "strict": true, "schema": {"type": "object"}}}});
    let structured = h.chat("summarize", schema).await;
    assert_eq!(structured.status(), 200);
    assert_eq!(structured.headers()["x-cogitator-model"], "plain", "the engine that cannot do structured output was passed over");

    let ordinary = h.chat("summarize", json!({})).await;
    assert_eq!(ordinary.headers()["x-cogitator-model"], "picky", "a request without the field still goes to the first member");

    let doc: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    let newest = &doc["recent"].as_array().unwrap().iter().find(|e| e["structured"] == true).unwrap().clone();
    assert_eq!(newest["outcome"], "degraded");
    assert_eq!(newest["activity"], "chat");
    assert!(newest["tried"][0].as_str().unwrap().contains("response_format"), "the log says why the first member was passed over: {newest}");
    h.finish().await;
}

#[tokio::test]
async fn a_server_error_from_one_engine_moves_the_chain_on_and_is_recorded() {
    let mut broken = engine("broken", 1000, 1, 600);
    broken.args.push("--error-on-chat".into());
    let h = start_with("fiveoh", vec![broken, engine("sound", 1000, 1, 600)], vec![role("judge", &["broken", "sound"])]).await;
    let r = h.chat("judge", json!({})).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-model"], "sound");
    assert_eq!(r.headers()["x-cogitator-degraded"], "true");

    let doc: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    let e = &doc["recent"][0];
    assert_eq!(e["outcome"], "degraded");
    assert_eq!(e["position"], 2);
    assert_eq!(e["of"], 2);
    assert!(e["tried"][0].as_str().unwrap().contains("answered 500"), "{e}");
    assert!(e["tried"][0].as_str().unwrap().contains("cannot serve"), "the engine's own words are kept: {e}");
    h.finish().await;

    // With nothing after it, the engine's failure is relayed as it is, and the log names it.
    let mut alone = engine("alone", 1000, 1, 600);
    alone.args.push("--error-on-chat".into());
    let h = start_with("fiveoh-last", vec![alone], vec![]).await;
    let r = h.chat("alone", json!({})).await;
    assert_eq!(r.status(), 500);
    let doc: Value = h.client.get(format!("{}/api/v1/activity", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(doc["recent"][0]["outcome"], "failed");
    assert_eq!(doc["failures"][0]["count"], 1);
    h.finish().await;
}

/// A fake engine that answers every chat request with `reply`.
fn reader(id: &str, reply: &str) -> EngineConfig {
    let mut e = engine(id, 500, 1, 600);
    e.args.extend(["--reply".to_string(), reply.to_string()]);
    e
}

const PIXEL: &str = "data:image/png;base64,iVBORw0KGgo=";

#[tokio::test]
async fn read_merges_the_readers_by_agreement_and_reports_the_disagreements() {
    let h = start_with(
        "read-merge",
        vec![reader("small", "Total 4,160\\nPage 3"), reader("careful", "Total 4,150\\nPage 3")],
        vec![role("read-fast", &["small"]), role("ocr", &["careful"])],
    )
    .await;
    let url = format!("{}/v1/cogitator/read", h.base);
    let body = json!({"effort": "thorough", "regions": [{"id": "p1", "kind": "page", "image": PIXEL}]});
    assert_eq!(h.client.post(&url).json(&body).send().await.unwrap().status(), 401);
    let reply: Value = h.client.post(&url).bearer_auth(&h.infer).json(&body).send().await.unwrap().json().await.unwrap();
    let region = &reply["regions"][0];
    assert_eq!(reply["effort"], "thorough");
    assert_eq!(region["id"], "p1");
    // The careful reader leads; the small model's reading of the total is kept as an alternative.
    assert_eq!(region["text"], "Total 4,150\nPage 3");
    assert_eq!(region["readers"], json!(["ocr", "read-fast"]));
    assert_eq!(region["disagreements"][0]["line"], 1);
    assert_eq!(region["disagreements"][0]["alternatives"][0]["text"], "Total 4,160");
    assert_eq!(region["confidence"], 0.75);
}

#[tokio::test]
async fn read_balanced_calls_the_careful_reader_only_when_the_small_reply_fails_the_check() {
    let h = start_with(
        "read-balanced",
        vec![reader("small", "| a | b |\\n|---|---|\\n| 1 | 2 |"), reader("careful", "careful reading")],
        vec![role("read-fast", &["small"]), role("ocr", &["careful"])],
    )
    .await;
    let url = format!("{}/v1/cogitator/read", h.base);
    let table = json!({"effort": "balanced", "regions": [{"id": "t", "kind": "table", "image": PIXEL}]});
    let reply: Value = h.client.post(&url).bearer_auth(&h.infer).json(&table).send().await.unwrap().json().await.unwrap();
    assert_eq!(reply["regions"][0]["readers"], json!(["read-fast"]));
    assert_eq!(reply["regions"][0]["confidence"], 0.6);
    // The same small reply is not a table for a plain page of text, so a page is fine; make it fail with an empty table.
    let h = start_with(
        "read-balanced-fail",
        vec![reader("small", "not a table"), reader("careful", "| a | b |\\n|---|---|\\n| 1 | 2 |")],
        vec![role("read-fast", &["small"]), role("ocr", &["careful"])],
    )
    .await;
    let url = format!("{}/v1/cogitator/read", h.base);
    let reply: Value = h.client.post(&url).bearer_auth(&h.infer).json(&table).send().await.unwrap().json().await.unwrap();
    let region = &reply["regions"][0];
    assert_eq!(region["readers"], json!(["ocr", "read-fast"]));
    assert!(region["notes"][0].as_str().unwrap().contains("failed the check"));
    let fast = json!({"effort": "fast", "regions": [{"id": "t", "kind": "table", "image": PIXEL}]});
    let reply: Value = h.client.post(&url).bearer_auth(&h.infer).json(&fast).send().await.unwrap().json().await.unwrap();
    assert_eq!(reply["regions"][0]["readers"], json!(["read-fast"]));
}

#[tokio::test]
async fn read_describes_a_figure_with_the_describe_role_and_the_caller_context() {
    let h = start_with(
        "read-figure",
        vec![reader("small", "Figure 2: Sales"), reader("viewer", "A bar chart of quarterly sales.")],
        vec![role("read-fast", &["small"]), role("describe", &["viewer"])],
    )
    .await;
    let url = format!("{}/v1/cogitator/read", h.base);
    let body = json!({"regions": [{"id": "f", "kind": "figure", "image": PIXEL, "context": "Figure 2 shows quarterly sales."}]});
    let reply: Value = h.client.post(&url).bearer_auth(&h.infer).json(&body).send().await.unwrap().json().await.unwrap();
    assert_eq!(reply["effort"], "balanced");
    assert_eq!(reply["regions"][0]["description"], "A bar chart of quarterly sales.");
    assert_eq!(reply["regions"][0]["text"], "Figure 2: Sales");
}

#[tokio::test]
async fn read_rejects_bad_requests_and_a_host_with_no_reader() {
    let h = start_with("read-bad", vec![reader("small", "x y z")], vec![role("read-fast", &["small"])]).await;
    let url = format!("{}/v1/cogitator/read", h.base);
    let post = |body: Value| h.client.post(&url).bearer_auth(&h.infer).json(&body).send();
    assert_eq!(post(json!({"effort": "max", "regions": [{"id": "a", "image": PIXEL}]})).await.unwrap().status(), 400);
    assert_eq!(post(json!({"regions": []})).await.unwrap().status(), 400);
    assert_eq!(post(json!({"regions": [{"id": "a", "image": "https://example.com/a.png"}]})).await.unwrap().status(), 400);
    assert_eq!(post(json!({"regions": [{"id": "a", "kind": "map", "image": PIXEL}]})).await.unwrap().status(), 400);
    assert_eq!(post(json!({"regions": [{"image": PIXEL}]})).await.unwrap().status(), 400);
    let none = start_with("read-none", vec![reader("small", "x y z")], vec![role("describe", &["small"])]).await;
    let response = none.client.post(format!("{}/v1/cogitator/read", none.base)).bearer_auth(&none.infer).json(&json!({"regions": [{"id": "a", "image": PIXEL}]})).send().await.unwrap();
    assert_eq!(response.status(), 404);
}

#[tokio::test]
async fn job_feed_requires_manage_scope_and_records_direct_calls_without_content() {
    let h = start("job-feed", vec![reader("small", "private-answer-marker")]).await;
    let url = format!("{}/api/v1/jobs", h.base);
    assert_eq!(h.client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(h.client.get(&url).bearer_auth(&h.infer).send().await.unwrap().status(), 403);
    for cursor in ["00", "-1", "18446744073709551616"] {
        assert_eq!(h.client.get(format!("{url}?since={cursor}")).bearer_auth(&h.manage).send().await.unwrap().status(), 400);
    }
    let response = h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(&h.infer)
        .header("x-augur-session", "session%2520one").header("x-augur-origin", "hermes")
        .header("x-augur-summary", "Describe%20the%20operation")
        .json(&json!({"model": "small", "messages": [{"role": "user", "content": "private-prompt-marker"}]}))
        .send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("private-answer-marker"));
    let page: Value = h.client.get(&url).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(page["version"], 1);
    let events = page["events"].as_array().unwrap();
    assert!(events.iter().enumerate().all(|(index, event)| event["seq"].as_str().and_then(|s| s.parse::<usize>().ok()) == Some(index + 1)));
    let job = events.iter().rev().find(|e| e["job"]["kind"] == "llm-request").unwrap()["job"].clone();
    assert_eq!(job["state"], "done");
    assert_eq!(job["stamp"]["sessionId"], "session%20one");
    assert_eq!(job["attribution"]["session"], "stamped");
    assert_eq!(job["attribution"]["origin"], "stamped");
    assert_eq!(job["summarySource"], "caller");
    assert_eq!(job["model"], "small");
    let snapshot: Value = h.client.get(format!("{}/api/v1/jobs/{}", h.base, job["localId"].as_str().unwrap())).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(snapshot, job);
    assert_eq!(h.client.get(format!("{}/api/v1/jobs/absent", h.base)).bearer_auth(&h.manage).send().await.unwrap().status(), 404);
    let empty: Value = h.client.get(format!("{url}?since={}", page["next"].as_str().unwrap())).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(empty["next"], page["next"]);
    assert_eq!(empty["more"], false);
    let bytes = std::fs::read(h.dir.join("jobs/events.jsonl")).unwrap();
    for forbidden in ["private-prompt-marker", "private-answer-marker", "\"messages\"", "\"choices\""] {
        assert!(!String::from_utf8_lossy(&bytes).contains(forbidden));
    }
    let capabilities: Value = h.client.get(format!("{}/v1/cogitator/capabilities", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert_eq!(capabilities["jobLedger"]["endpoint"], "/api/v1/jobs");
    h.manager.shutdown().await;
    assert!(h.manager.jobs().unwrap().page(0).unwrap().events.iter().any(|e| e.job.kind == cogitator::jobs::Kind::ModelEvict && e.job.state == cogitator::jobs::State::Done));
}

#[tokio::test]
async fn requests_can_start_a_cold_engine_while_the_job_log_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("jobs")).unwrap();
    std::fs::write(dir.path().join("jobs/events.jsonl"), b"invalid checkpoint\n").unwrap();
    let mut cfg: Config = serde_json::from_value(json!({"data_dir": dir.path()})).unwrap();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            axum::Json(json!({"choices": [{"message": {"role": "assistant", "content": "The cold engine answered."}}]}))
        }),
    );
    cfg.engines = vec![bound_engine("small", 500, app).await];
    cfg.roles = vec![role("read-fast", &["small"])];
    cfg.validate().unwrap();
    let keys_path = dir.path().join("keys.json");
    let mut keys = KeyStore::open(&keys_path).unwrap();
    let manage = keys.create("test-manage", Scope::Manage).unwrap();
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager.clone(), keys_path).unwrap().without_share_request_notifications();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    let client = reqwest::Client::new();
    let feed = client.get(format!("{base}/api/v1/jobs")).bearer_auth(&manage).send().await.unwrap();
    assert_eq!(feed.status(), 503);
    assert_eq!(feed.headers()["x-cogitator-error"], "job_log_unavailable");
    assert!(!manager.is_loaded("small"));

    let response = client.post(format!("{base}/v1/chat/completions")).bearer_auth(&manage)
        .json(&json!({"model": "small", "messages": []})).send().await.unwrap();
    let status = response.status();
    let error = response.headers().get("x-cogitator-error").cloned();
    let body = response.text().await.unwrap();
    assert_eq!(error, None, "HTTP {status}: {body}\n{}", std::fs::read_to_string(dir.path().join("logs/small.log")).unwrap_or_default());
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("The cold engine answered."));
    assert!(manager.is_loaded("small"));

    let response = client.post(format!("{base}/v1/cogitator/read")).bearer_auth(&manage)
        .json(&json!({"effort": "fast", "regions": [{"id": "a", "kind": "text", "image": PIXEL}]}))
        .send().await.unwrap();
    let status = response.status();
    let error = response.headers().get("x-cogitator-error").cloned();
    let body = response.text().await.unwrap();
    assert_eq!(error, None, "HTTP {status}: {body}\n{}", std::fs::read_to_string(dir.path().join("logs/small.log")).unwrap_or_default());
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("The cold engine answered."));
    manager.shutdown().await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn job_feed_tracks_running_streams_and_client_cancellation() {
    let h = start("job-stream", vec![engine("small", 1000, 1, 600)]).await;
    let response = h.client.post(format!("{}/v1/chat/completions", h.base)).bearer_auth(&h.infer)
        .header("x-augur-summary", "Stream%20a%20reply")
        .json(&json!({"model": "small", "stream": true, "stream_delay_ms": 2000, "messages": []})).send().await.unwrap();
    let log = h.manager.jobs().unwrap();
    let page = log.page(0).unwrap();
    let id = page.events.iter().rev().find(|e| e.job.kind == cogitator::jobs::Kind::LlmRequest && e.job.parent_id.is_none()).unwrap().job.local_id.clone();
    assert_eq!(log.get(&id).unwrap().state, cogitator::jobs::State::Running);
    drop(response);
    for _ in 0..30 {
        if log.get(&id).unwrap().state.terminal() { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(log.get(&id).unwrap().state, cogitator::jobs::State::Canceled);
    h.manager.shutdown().await;
}

#[tokio::test]
async fn job_summaries_use_a_local_role_without_forwarding_or_recursion() {
    let far = node("summary-remote", "remote", vec![reader("missing", "REMOTE SUMMARY")], vec![], vec![]).await;
    let h = node("job-summary", "here", vec![reader("small", "Explain the local operation.")], vec![role("summarize", &["missing@remote", "small"])], vec![peer_of("remote", &far)]).await;
    let warm = h.manager.ensure_loaded("small", Class::Normal).await.unwrap();
    let response = h.chat("small", json!({})).await;
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    drop(warm);
    let log = h.manager.jobs().unwrap();
    let id = log.page(0).unwrap().events.iter().find(|e| e.job.kind == cogitator::jobs::Kind::LlmRequest && e.job.stamp.summary.is_none()).unwrap().job.local_id.clone();
    for _ in 0..40 {
        if log.get(&id).unwrap().summary_source == "local-model" { break; }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(log.get(&id).unwrap().summary_source, "local-model");
    assert_eq!(log.get(&id).unwrap().summary, "Explain the local operation.");
    let page = log.page(0).unwrap();
    let summaries: std::collections::HashSet<_> = page.events.iter().filter(|e| e.job.model.as_deref() == Some("summarize")).map(|e| e.job.id.clone()).collect();
    assert!(summaries.len() <= 3);
    assert!(far.manager.jobs().unwrap().page(0).unwrap().events.is_empty());
    assert!(page.events.iter().filter(|e| e.job.model.as_deref() == Some("summarize")).all(|e| e.job.summary_source == "caller"));
    h.manager.shutdown().await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!h.manager.is_loaded("small"));
}

#[tokio::test]
async fn job_feed_reports_an_expired_cursor_without_resetting_it() {
    use cogitator::jobs::{JobLog, Kind, State};
    let dir = tempfile::tempdir().unwrap();
    let log = JobLog::open(dir.path()).unwrap();
    let mut job = log.begin(Kind::Download, None, Some("weights"), "download").unwrap();
    job.running().unwrap();
    job.finish(State::Done, "downloaded").unwrap();
    let id = job.local_id.clone();
    drop(job);
    drop(log);
    let path = dir.path().join("jobs/events.jsonl");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut aged = String::new();
    for line in text.lines() {
        let mut value: Value = serde_json::from_str(line).unwrap();
        if value.get("seq").is_some() { value["at"] = json!(0); }
        aged.push_str(&serde_json::to_string(&value).unwrap());
        aged.push('\n');
    }
    std::fs::write(&path, aged).unwrap();
    let cfg: Config = serde_json::from_value(json!({"data_dir": dir.path()})).unwrap();
    let keys_path = dir.path().join("keys.json");
    let mut keys = KeyStore::open(&keys_path).unwrap();
    let manage = keys.create("reader", Scope::Manage).unwrap();
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager, keys_path).unwrap().without_share_request_notifications();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/v1/jobs", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    let client = reqwest::Client::new();
    let response = client.get(format!("{url}?since=0")).bearer_auth(&manage).send().await.unwrap();
    assert_eq!(response.status(), 410);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], "cursor_expired");
    assert_eq!(body["error"]["oldest"], "3");
    assert_eq!(body["error"]["retentionDays"], 7);
    let fresh: Value = client.get(format!("{url}?since=3")).bearer_auth(&manage).send().await.unwrap().json().await.unwrap();
    assert_eq!(fresh["next"], "3");
    assert_eq!(fresh["more"], false);
    assert_eq!(fresh["events"], json!([]));
    let snapshot = client.get(format!("{url}/{id}")).bearer_auth(&manage).send().await.unwrap();
    assert_eq!(snapshot.status(), 200);
    assert_eq!(client.get(format!("{url}?since=4")).bearer_auth(&manage).send().await.unwrap().status(), 400);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn model_card_requests_record_metadata_without_the_card_or_reply() {
    use cogitator::profiles::Reader;
    let h = start_with("profile-job", vec![reader("small", "private-profile-answer")], vec![role("summarize", &["small"])]).await;
    let reader = cogitator::profiles::LocalReader::new(h.manager.clone(), "test");
    assert_eq!(reader.read("private-profile-prompt").await.unwrap(), "private-profile-answer");
    let page = h.manager.jobs().unwrap().page(0).unwrap();
    let job = page.events.iter().rev().find(|e| e.job.activity == "read model card").unwrap();
    assert_eq!(job.job.state, cogitator::jobs::State::Done);
    assert_eq!(job.job.summary_source, "caller");
    assert_eq!(job.job.model.as_deref(), Some("small"));
    let bytes = std::fs::read(h.dir.join("jobs/events.jsonl")).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("private-profile-prompt"));
    assert!(!String::from_utf8_lossy(&bytes).contains("private-profile-answer"));
    h.manager.shutdown().await;
}

#[tokio::test]
async fn forwarded_jobs_keep_encoded_stamps_and_link_the_originating_request() {
    let far = node("ledger-stamp-far", "far", vec![engine("small", 1000, 1, 600)], vec![], vec![]).await;
    let near = node("ledger-stamp-near", "near", vec![], vec![role("work", &["small@far"])], vec![peer_of("far", &far)]).await;
    let response = near.client.post(format!("{}/v1/chat/completions", near.base)).bearer_auth(&near.infer)
        .header("x-augur-session", "shared%2520session").header("x-augur-origin", "hermes")
        .header("x-augur-summary", "The%20caller%20requested%20a%20reply.")
        .json(&json!({"model": "work", "messages": []})).send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    let near_page = near.manager.jobs().unwrap().page(0).unwrap();
    let far_page = far.manager.jobs().unwrap().page(0).unwrap();
    let near_job = near_page.events.iter().rev().find(|e| e.job.kind == cogitator::jobs::Kind::LlmRequest).unwrap();
    let far_job = far_page.events.iter().rev().find(|e| e.job.kind == cogitator::jobs::Kind::LlmRequest).unwrap();
    assert_ne!(near_page.node, far_page.node);
    assert_eq!(far_job.job.parent_id.as_deref(), Some(near_job.job.id.as_str()));
    for job in [&near_job.job, &far_job.job] {
        assert_eq!(job.state, cogitator::jobs::State::Done);
        assert_eq!(job.stamp.session_id.as_deref(), Some("shared%20session"));
        assert_eq!(job.attribution.session, cogitator::jobs::Source::Stamped);
    }
    assert!(far_page.events.iter().all(|e| e.job.node == far_page.node));
    far.manager.shutdown().await;
    near.manager.shutdown().await;
}

#[tokio::test]
async fn backups_suggest_reads_full_and_reduced_peers_and_writes_valid_config() {
    use cogitator_core::config::PeerConfig;

    let remote = start_node("suggest-remote", "remote", vec![engine("model", 100, 1, 600)], Vec::new(), Default::default(), Vec::new()).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let key_file = dir.path().join("peer.key");
    std::fs::write(&key_file, &remote.manage).unwrap();
    let infer_file = dir.path().join("infer.key");
    std::fs::write(&infer_file, &remote.infer).unwrap();
    let rejected_key = format!("{}-rejected", remote.infer);
    let rejected_file = dir.path().join("rejected.key");
    std::fs::write(&rejected_file, &rejected_key).unwrap();
    for (endpoint, status) in [("/api/v1/catalog", 403), ("/v1/cogitator/capabilities", 200)] {
        let response = remote.client.get(format!("{}{endpoint}", remote.base)).bearer_auth(&remote.infer).send().await.unwrap();
        assert_eq!(response.status(), status);
    }
    let peers = vec![
        PeerConfig { name: "remote".into(), url: "http://127.0.0.1:9".into(), urls: vec![remote.base.clone()], key: None, key_file: Some(key_file) },
        PeerConfig { name: "infer-only".into(), url: "http://127.0.0.1:9".into(), urls: vec![remote.base.clone()], key: None, key_file: Some(infer_file) },
        PeerConfig { name: "rejected".into(), url: remote.base.clone(), urls: Vec::new(), key: None, key_file: Some(rejected_file) },
        PeerConfig { name: "offline".into(), url: "http://127.0.0.1:9".into(), urls: Vec::new(), key: None, key_file: None },
        PeerConfig { name: "missing-key".into(), url: remote.base.clone(), urls: Vec::new(), key: None, key_file: Some(dir.path().join("missing.key")) },
    ];
    let cfg = Config {
        listen: "127.0.0.1:0".into(), name: Some("local".into()), peers, data_dir: dir.path().to_path_buf(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000, preempt_drain_secs: 1, cap_percent: None, warm: Vec::new() },
        engines: vec![engine("model", 100, 1, 600), engine("different", 110, 1, 600)], roles: Vec::new(),
        register: Default::default(), register_port_base: free_port(), gate: None, media: None, sd: None, access: None, lease: Default::default(), sharing: Default::default(),
    };
    cfg.validate().unwrap();
    let original = toml::to_string(&cfg).unwrap().replace('\n', "\r\n");
    std::fs::write(&path, &original).unwrap();
    let command = || {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cogitator"));
        command.arg("--config").arg(&path).args(["backups", "suggest"]).env_remove("RUST_LOG").env("COGITATOR_NO_NOTIFY", "1");
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        command
    };
    let check_keys = |output: &std::process::Output| {
        for secret in [&remote.manage, &remote.infer, &rejected_key] {
            assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
            assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
        }
    };
    let output = command().output().await.unwrap();
    check_keys(&output);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.stderr.is_empty());
    for (name, note) in [
        ("remote", "full detail (catalog)"),
        (
            "infer-only",
            "reduced detail (catalog access denied, using capabilities). Declared uses unavailable. Same model only. Memory budget unavailable. Capacity unchecked",
        ),
        ("rejected", "unavailable (catalog access denied, no readable capabilities or model list)"),
        ("missing-key", "unavailable (cannot read key_file)"),
    ] {
        let prefix = format!("peer {name:?}:");
        assert_eq!(stdout.lines().filter(|line| line.starts_with(&prefix)).collect::<Vec<_>>(), [format!("{prefix} {note}")]);
    }
    let offline: Vec<_> = stdout.lines().filter(|line| line.starts_with("peer \"offline\":")).collect();
    assert!(matches!(offline.as_slice(), ["peer \"offline\": unavailable (cannot connect)" | "peer \"offline\": unavailable (no answer)"]));
    let backup_lines: Vec<_> = stdout.lines().filter(|line| line.starts_with("backups = ")).collect();
    assert_eq!(backup_lines, ["backups = [\"model@infer-only\", \"model@remote\"]", "backups = [\"model@remote\"]"]);
    assert!(stdout.contains("\"model@infer-only\": same model; capacity unchecked"));
    assert!(stdout.lines().any(|line| line == "  \"model@remote\": same model"));
    assert!(stdout.contains("different model, same kind text, shared use chat"));
    assert!(stdout.contains("summary: 2 engine(s) with suggestions"));
    assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes());
    assert!(!dir.path().join("config.toml.pre-suggest").exists());
    let output = command().arg("--write").env("RUST_LOG", "trace").output().await.unwrap();
    check_keys(&output);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("TRACE"));
    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.engines[0].backups, ["model@infer-only", "model@remote"]);
    assert_eq!(loaded.engines[1].backups, ["model@remote"]);
    assert_eq!(std::fs::read(dir.path().join("config.toml.pre-suggest")).unwrap(), original.as_bytes());
    let next = std::fs::read_to_string(&path).unwrap();
    let next = backup_lines.iter().fold(next, |text, line| text.replace(&format!("{line}\r\n"), ""));
    assert_eq!(next, original.replace("backups = []", ""));
    let output = command().args(["--max", "3"]).output().await.unwrap();
    assert!(!output.status.success());
    remote.finish().await;
}

#[tokio::test]
async fn backups_suggest_checks_peer_ledger_budgets_and_labels_unknown_capacity() {
    use axum::{Json, Router, http::StatusCode, routing::get};
    use cogitator_core::config::PeerConfig;

    for (status, ledger, expected, unchecked) in [
        (StatusCode::OK, json!({"budget_mb": 4000, "free_mb": 0}), "fit", false),
        (StatusCode::FORBIDDEN, json!({}), "model", true),
        (StatusCode::OK, json!({}), "model", true),
        (StatusCode::OK, json!({"budget_mb": "unknown"}), "model", true),
    ] {
        let app = Router::new()
            .route("/api/v1/catalog", get(|| async {
                Json(json!({"engines": [
                    {"id": "model", "kind": "text", "memory_mb": 12000, "uses": ["chat"]},
                    {"id": "fit", "kind": "text", "memory_mb": 4000, "uses": ["chat"]},
                ]}))
            }))
            .route("/api/v1/ledger", get(move || {
                let ledger = ledger.clone();
                async move { (status, Json(ledger)) }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config {
            listen: "127.0.0.1:0".into(), name: Some("local".into()), data_dir: dir.path().to_path_buf(),
            peers: vec![PeerConfig { name: "remote".into(), url, urls: Vec::new(), key: None, key_file: None }],
            ledger: LedgerConfig { total_mb: 16000, floor_mb: 1000, preempt_drain_secs: 1, cap_percent: None, warm: Vec::new() },
            engines: vec![engine("model", 12000, 1, 600)], roles: Vec::new(),
            register: Default::default(), register_port_base: free_port(), gate: None, media: None, sd: None, access: None, lease: Default::default(), sharing: Default::default(),
        };
        cfg.validate().unwrap();
        std::fs::write(&path, toml::to_string(&cfg).unwrap()).unwrap();
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cogitator"));
        command.arg("--config").arg(&path).args(["backups", "suggest"]).env_remove("RUST_LOG").env("COGITATOR_NO_NOTIFY", "1");
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let output = command.output().await.unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains(&format!("backups = [\"{expected}@remote\"]")), "{stdout}");
        assert_eq!(stdout.contains("Memory budget unavailable"), unchecked, "{stdout}");
        let reason = stdout.lines().find(|line| line.starts_with("  \"")).unwrap();
        assert_eq!(reason.contains("capacity unchecked"), unchecked, "{stdout}");
        assert!(output.stderr.is_empty());
        server.abort();
    }
}

#[tokio::test]
async fn backups_suggest_uses_the_model_list_when_capabilities_are_unreadable() {
    use axum::{Json, Router, http::StatusCode, routing::get};

    let app = Router::new()
        .route("/api/v1/catalog", get(|| async { StatusCode::UNAUTHORIZED }))
        .route("/v1/cogitator/capabilities", get(|| async { Json(json!({})) }))
        .route("/v1/models", get(|| async { Json(json!({"data": [{"id": "model"}, {"id": "role-only", "role": true}, {"id": "forwarded@other"}]})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg: Config = toml::from_str(&format!("data_dir = '.'\n[[peers]]\nname = 'old'\nurl = '{url}'\n")).unwrap();
    cfg.data_dir = dir.path().to_path_buf();
    cfg.engines = vec![engine("model", 100, 1, 600), engine("role-only", 100, 1, 600)];
    std::fs::write(&path, toml::to_string(&cfg).unwrap()).unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cogitator"));
    command.arg("--config").arg(&path).args(["backups", "suggest"]).env_remove("RUST_LOG").env("COGITATOR_NO_NOTIFY", "1");
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let output = command.output().await.unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("peer \"old\": reduced detail (catalog access denied, using model list). Kinds and uses unavailable. Same model only. Memory cost unavailable. Memory budget unavailable. Capacity unchecked"));
    assert_eq!(stdout.lines().filter(|line| line.starts_with("backups = ")).collect::<Vec<_>>(), ["backups = [\"model@old\"]"]);
    assert!(stdout.contains("\"model@old\": same model; capacity unchecked"));
    server.abort();
}

struct AppPeer {
    config: cogitator_core::config::PeerConfig,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}

async fn app_peer(name: &str, status: u16, models_up: bool) -> AppPeer {
    use axum::routing::{any, get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let called = calls.clone();
    let router = axum::Router::new()
        .route("/v1/models", get(move || async move { (if models_up { axum::http::StatusCode::OK } else { axum::http::StatusCode::SERVICE_UNAVAILABLE }, axum::Json(json!({"data": [{"id": "guard"}]}))) }))
        .route("/v1/cogitator/app/{id}/{*path}", any(move |req: axum::extract::Request| {
            let called = called.clone();
            async move {
                called.fetch_add(1, Ordering::SeqCst);
                let (parts, body) = req.into_parts();
                let body = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
                let answer = json!({
                    "method": parts.method.as_str(), "path": parts.uri.path(), "query": parts.uri.query(),
                    "body": String::from_utf8(body.to_vec()).unwrap(),
                    "custom": parts.headers.get("x-service-option").and_then(|v| v.to_str().ok()),
                    "via": parts.headers.get("x-cogitator-via").and_then(|v| v.to_str().ok()),
                    "class": parts.headers.get("x-cogitator-class").and_then(|v| v.to_str().ok()),
                    "peer_auth": parts.headers.get("authorization").is_some_and(|v| v == "Bearer service-peer-key"),
                    "hop_present": parts.headers.contains_key("x-hop-only"),
                });
                (axum::http::StatusCode::from_u16(status).unwrap(), axum::Json(answer))
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    AppPeer { config: cogitator_core::config::PeerConfig { name: name.into(), url, urls: Vec::new(), key: Some("service-peer-key".into()), key_file: None }, calls, server }
}

#[tokio::test]
async fn app_failover_preserves_the_request_and_reports_the_peer() {
    let first = app_peer("first", 503, true).await;
    let second = app_peer("second", 200, true).await;
    let mut local = broken("local");
    local.passthrough = true;
    local.backups = vec!["guard@first".into(), "guard@second".into()];
    let h = node("app-failover", "near", vec![local], vec![], vec![first.config.clone(), second.config.clone()]).await;
    let r = h.client.patch(format!("{}/v1/cogitator/app/local/check/deep%2Fpart?mode=fast&x=1", h.base)).bearer_auth(&h.low)
        .header("content-type", "application/octet-stream").header("x-service-option", "strict")
        .header("connection", "x-hop-only").header("x-hop-only", "remove").body("original body").send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-host"], "second");
    assert_eq!(r.headers()["x-cogitator-model"], "guard");
    assert_eq!(r.headers()["x-cogitator-chain-position"], "3/3");
    assert_eq!(r.headers()["x-cogitator-degraded"], "true");
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["method"], "PATCH");
    assert_eq!(body["path"], "/v1/cogitator/app/guard/check/deep%2Fpart");
    assert_eq!(body["query"], "mode=fast&x=1");
    assert_eq!(body["body"], "original body");
    assert_eq!(body["custom"], "strict");
    assert_eq!(body["via"], "near");
    assert_eq!(body["class"], "low");
    assert_eq!(body["peer_auth"], true);
    assert_eq!(body["hop_present"], false);
    assert_eq!(first.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(second.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    h.finish().await;
    first.server.abort();
    second.server.abort();
}

#[tokio::test]
async fn app_local_answers_and_client_errors_never_call_the_peer() {
    let peer = app_peer("remote", 200, true).await;
    let mut local = engine("local", 100, 1, 600);
    local.passthrough = true;
    local.backups = vec!["guard@remote".into()];
    let h = node("app-local", "near", vec![local], vec![], vec![peer.config.clone()]).await;
    for (path, status) in [("health", 200), ("missing", 404)] {
        let r = h.client.get(format!("{}/v1/cogitator/app/local/{path}", h.base)).bearer_auth(&h.infer).send().await.unwrap();
        assert_eq!(r.status(), status);
        assert_eq!(r.headers()["x-cogitator-host"], "near");
        assert_eq!(r.headers()["x-cogitator-chain-position"], "1/2");
        assert!(!r.headers().contains_key("x-cogitator-degraded"));
        let _ = r.bytes().await.unwrap();
    }
    assert_eq!(peer.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    h.finish().await;
    peer.server.abort();
}

#[tokio::test]
async fn app_peer_client_errors_do_not_try_the_next_backup() {
    let first = app_peer("first", 422, true).await;
    let second = app_peer("second", 200, true).await;
    let mut local = broken("local");
    local.passthrough = true;
    local.backups = vec!["guard@first".into(), "guard@second".into()];
    let h = node("app-peer-client-error", "near", vec![local], vec![], vec![first.config.clone(), second.config.clone()]).await;
    let r = h.client.post(format!("{}/v1/cogitator/app/local/check", h.base)).bearer_auth(&h.infer).body("bad input").send().await.unwrap();
    assert_eq!(r.status(), 422);
    assert_eq!(r.json::<Value>().await.unwrap()["body"], "bad input");
    assert_eq!(first.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(second.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    h.finish().await;
    first.server.abort();
    second.server.abort();
}

#[tokio::test]
async fn app_failover_keeps_the_local_error_when_every_backup_fails() {
    let peer = app_peer("remote", 503, true).await;
    let mut local = broken("local");
    local.passthrough = true;
    local.backups = vec!["guard@remote".into()];
    let h = node("app-all-down", "near", vec![local], vec![], vec![peer.config.clone()]).await;
    let r = h.client.get(format!("{}/v1/cogitator/app/local/check", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert_eq!(r.json::<Value>().await.unwrap()["error"]["code"], "engine_unavailable");
    assert_eq!(peer.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    h.finish().await;
    peer.server.abort();
}

#[tokio::test]
async fn app_forwarded_requests_do_not_fail_over_again() {
    let peer = app_peer("remote", 200, true).await;
    let mut local = broken("local");
    local.passthrough = true;
    local.backups = vec!["guard@remote".into()];
    let h = node("app-loop-guard", "near", vec![local], vec![], vec![peer.config.clone()]).await;
    let r = h.client.get(format!("{}/v1/cogitator/app/local/check", h.base)).bearer_auth(&h.infer).header("x-cogitator-via", "other").send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert_eq!(r.json::<Value>().await.unwrap()["error"]["code"], "engine_unavailable");
    assert_eq!(peer.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    h.finish().await;
    peer.server.abort();
}

#[tokio::test]
async fn app_transport_failure_tries_a_peer() {
    let peer = app_peer("remote", 200, true).await;
    let mut local = engine("local", 100, 1, 600);
    local.args.push("--crash-on-chat".into());
    local.passthrough = true;
    local.backups = vec!["guard@remote".into()];
    let h = node("app-transport", "near", vec![local], vec![], vec![peer.config.clone()]).await;
    let r = h.client.post(format!("{}/v1/cogitator/app/local/v1/chat/completions", h.base)).bearer_auth(&h.infer).json(&json!({"text": "hello"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-host"], "remote");
    assert_eq!(r.json::<Value>().await.unwrap()["method"], "POST");
    assert_eq!(peer.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    h.finish().await;
    peer.server.abort();
}

#[tokio::test]
async fn app_failover_reaches_the_peer_gateway_service() {
    let mut guard = engine("guard", 100, 1, 600);
    guard.passthrough = true;
    let far = node("app-real-far", "far", vec![guard], vec![], vec![]).await;
    let mut local = broken("local");
    local.passthrough = true;
    local.backups = vec!["guard@far".into()];
    let near = node("app-real-near", "near", vec![local], vec![], vec![peer_of("far", &far)]).await;
    let r = near.client.post(format!("{}/v1/cogitator/app/local/classify?mode=fast", near.base)).bearer_auth(&near.infer).json(&json!({"text": "hello"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-host"], "far");
    assert_eq!(r.headers()["x-cogitator-chain-position"], "2/2");
    assert_eq!(r.headers()["x-cogitator-degraded"], "true");
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["text"], "hello");
    assert_eq!(body["query"], "mode=fast");
    near.finish().await;
    far.finish().await;
}

#[tokio::test]
async fn app_failover_skips_a_peer_marked_down_by_the_poll() {
    let peer = app_peer("remote", 200, false).await;
    let mut local = broken("local");
    local.passthrough = true;
    local.backups = vec!["guard@remote".into()];
    let h = node("app-peer-down", "near", vec![local], vec![], vec![peer.config.clone()]).await;
    let mut down = false;
    for _ in 0..80 {
        let hosts: Value = h.client.get(format!("{}/api/v1/hosts", h.base)).bearer_auth(&h.manage).send().await.unwrap().json().await.unwrap();
        if hosts["peers"][0]["up"] == false {
            down = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(down, "the poll must mark the peer down before the service request");
    let r = h.client.get(format!("{}/v1/cogitator/app/local/check", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert_eq!(r.json::<Value>().await.unwrap()["error"]["code"], "engine_unavailable");
    assert_eq!(peer.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    h.finish().await;
    peer.server.abort();
}

#[tokio::test]
async fn app_without_backups_keeps_its_existing_upstream_model_handling() {
    let mut local = engine("local", 100, 1, 600);
    local.passthrough = true;
    local.upstream_model = Some("upstream".into());
    let h = start("app-no-backups", vec![local]).await;
    let r = h.client.post(format!("{}/v1/cogitator/app/local/v1/chat/completions", h.base)).bearer_auth(&h.infer).json(&json!({"model": "caller"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-cogitator-chain-position"], "1/1");
    assert_eq!(r.json::<Value>().await.unwrap()["model"], "upstream");
    h.finish().await;
}

#[tokio::test]
async fn manage_can_list_and_replace_share_models() {
    let h = start("share-manage", vec![engine("before", 1000, 1, 600), engine("after", 1000, 1, 600)]).await;
    let mut keys = KeyStore::open(&h.dir.join("keys.json")).unwrap();
    let guest = keys.create_share("guest", vec![shared_model("before", Class::Low)]).unwrap();
    let key = keys.verify(&guest).unwrap();
    let path = format!("{}/api/v1/shares", h.base);
    let update = format!("{path}/{}/grants", key.id);
    let replacement = json!({"grants": [{"id": "after", "kind": "model", "class": "normal"}]});

    for token in [&guest, &h.infer] {
        let response = h.client.get(&path).bearer_auth(token).send().await.unwrap();
        assert_error(response, 403, "insufficient_scope").await;
        let response = h.client.put(&update).bearer_auth(token).json(&replacement).send().await.unwrap();
        assert_error(response, 403, "insufficient_scope").await;
    }
    let list = h.client.get(&path).bearer_auth(&h.manage).send().await.unwrap().text().await.unwrap();
    assert!(!list.contains(&guest));
    assert!(!list.contains(&key.hash));
    assert_eq!(
        serde_json::from_str::<Value>(&list).unwrap()["shares"],
        json!([{
            "id": key.id, "name": "guest", "devices": [{"id": key.id, "name": "guest", "created": key.created, "last_seen": null, "revoked": false}],
            "grants": [{"id": "before", "kind": "model", "class": "low"}],
            "usage": [{"id": "before", "kind": "model", "last_24h": 0, "last_7d": 0}],
        }])
    );
    for invalid in [
        json!([{"id": "", "kind": "model"}]),
        json!([{"id": "after", "kind": "model", "class": "interactive"}]),
        json!([{"id": "after", "kind": "model"}, {"id": "after", "kind": "model", "class": "normal"}]),
    ] {
        let response = h
            .client
            .put(&update)
            .bearer_auth(&h.manage)
            .json(&json!({"grants": invalid}))
            .send()
            .await
            .unwrap();
        assert_error(response, 400, "invalid_share_input").await;
    }
    let infer_id = keys.verify(&h.infer).unwrap().id.as_str();
    let response = h.client.put(format!("{path}/{infer_id}/grants")).bearer_auth(&h.manage).json(&replacement).send().await.unwrap();
    assert_error(response, 404, "share_not_found").await;
    assert_eq!(h.chat_as(&guest, "before").await.status(), 200);
    let response = h.client.put(&update).bearer_auth(&h.manage).json(&replacement).send().await.unwrap();
    assert_eq!(response.status(), 204);
    assert_error(h.chat_as(&guest, "before").await, 403, "model_not_shared").await;
    assert_eq!(h.chat_as(&guest, "after").await.status(), 200);
    let keys = KeyStore::open(&h.dir.join("keys.json")).unwrap();
    assert_eq!(json!(keys.person(&key.id).unwrap().grants(|_| false)), replacement["grants"]);
    h.finish().await;
}

const PUBLIC_SHARE_URL: &str = "https://share.example.invalid";

async fn share_listener(h: &Harness, tokens: Option<std::sync::Arc<dyn cogitator::cloudflare::ServiceTokens>>) -> String {
    let config = cogitator_core::config::ShareConfig {
        public_base_url: Some(PUBLIC_SHARE_URL.into()),
        trust_cloudflare_connecting_ip: true,
        ..Default::default()
    };
    let state = gateway::app_state(h.manager.clone(), h.dir.join("keys.json")).unwrap().without_share_request_notifications().with_sharing(config, tokens);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, gateway::router(state).into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
    });
    base
}

async fn share_invite(h: &Harness, base: &str, person: &str, grants: Value) -> Value {
    let response = h.client.post(format!("{base}/api/v1/shares/invites")).bearer_auth(&h.manage)
        .json(&json!({"person": person, "grants": grants})).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    response.json().await.unwrap()
}

fn share_redeem(h: &Harness, base: &str, invite: &Value, device: &str) -> reqwest::RequestBuilder {
    h.client.post(format!("{base}/v1/cogitator/share/redeem"))
        .json(&json!({"code": invite["code"], "device": device}))
}

async fn share_get(h: &Harness, base: &str, key: &str, path: &str) -> Value {
    let response = h.client.get(format!("{base}{path}")).bearer_auth(key).send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.json().await.unwrap()
}

#[tokio::test]
async fn share_invites_are_opaque_single_use_and_expire() {
    use base64::Engine as _;
    let h = start("share-invite", vec![]).await;
    let base = share_listener(&h, None).await;
    let path = h.dir.join("keys.json");
    let grant = json!([{"id": "chat", "kind": "role"}]);
    let invite = share_invite(&h, &base, "guest", grant.clone()).await;
    let code = invite["code"].as_str().unwrap();
    let parts: Vec<_> = code.split('.').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], "cgs1");
    assert_eq!(base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(parts[1]).unwrap(), PUBLIC_SHARE_URL.as_bytes());
    assert!(hex::decode(parts[2]).unwrap().len() >= 16);
    assert!(invite["expires_at"].as_u64().unwrap().abs_diff(cogitator::usage::now_secs() + 86400) <= 2);
    assert!(!std::fs::read_to_string(&path).unwrap().contains(code));
    assert_error(share_redeem(&h, &base, &invite, code).send().await.unwrap(), 400, "invalid_invite").await;

    let (a, b) = tokio::join!(share_redeem(&h, &base, &invite, "laptop").send(), share_redeem(&h, &base, &invite, "desktop").send());
    let (a, b) = (a.unwrap(), b.unwrap());
    let (success, failure) = if a.status() == 200 { (a, b) } else { (b, a) };
    assert_eq!(success.status(), 200);
    assert_eq!(success.headers()["cache-control"], "no-store");
    let redeemed: Value = success.json().await.unwrap();
    let key = redeemed["key"].as_str().unwrap();
    assert_eq!(redeemed["cogitator_share"], 2);
    assert_eq!(redeemed["access"], Value::Null);
    assert_eq!(redeemed["url"], PUBLIC_SHARE_URL);
    assert_eq!(redeemed["grants"], json!([{"id": "chat", "kind": "role", "class": "low"}]));
    assert!(!std::fs::read_to_string(&path).unwrap().contains(key));
    assert_eq!(failure.status(), 400);
    let invalid: Value = failure.json().await.unwrap();

    let expired = share_invite(&h, &base, "expired", grant).await;
    let mut data: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    data["invites"][0]["expires_at"] = json!(0);
    std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
    for offer in [&invite, &expired, &json!({"code": "cgs1.unknown.forged"})] {
        let response = share_redeem(&h, &base, offer, "replay").send().await.unwrap();
        assert_eq!(response.status(), 400);
        assert_eq!(response.json::<Value>().await.unwrap(), invalid);
    }
    for body in ["{".to_string(), "x".repeat(17 * 1024)] {
        let response = h.client.post(format!("{base}/v1/cogitator/share/redeem")).body(body).send().await.unwrap();
        assert_eq!(response.status(), 400);
        assert_eq!(response.json::<Value>().await.unwrap(), invalid);
    }
    for (method, suffix) in [(reqwest::Method::GET, "me"), (reqwest::Method::POST, "requests"), (reqwest::Method::POST, "redeem/unknown")] {
        assert_error(h.client.request(method, format!("{base}/v1/cogitator/share/{suffix}")).send().await.unwrap(), 401, "missing_key").await;
    }
    assert_error(h.client.get(format!("{base}/v1/cogitator/share/me")).bearer_auth(&h.manage).send().await.unwrap(), 403, "insufficient_scope").await;
    let me = share_get(&h, &base, key, "/v1/cogitator/share/me").await;
    let readable = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"{").unwrap();
    assert_eq!(share_get(&h, &base, key, "/v1/cogitator/share/me").await, me);
    let response = h.client.post(format!("{base}/api/v1/shares/invites")).bearer_auth(&h.manage)
        .json(&json!({"person": "unavailable"})).send().await.unwrap();
    assert_error(response, 503, "share_unavailable").await;
    std::fs::write(&path, readable).unwrap();
    h.finish().await;
}

#[tokio::test]
async fn share_redemption_limits_failures_by_address_and_globally() {
    let h = start("share-rate", vec![]).await;
    let base = share_listener(&h, None).await;
    let invite = json!({"code": "forged"});
    for index in 1..=8 {
        let response = share_redeem(&h, &h.base, &invite, "desktop").header("cf-connecting-ip", format!("192.0.2.{index}")).send().await.unwrap();
        assert_error(response, 400, "invalid_invite").await;
    }
    assert_error(share_redeem(&h, &h.base, &invite, "desktop").header("cf-connecting-ip", "192.0.2.99")
        .send().await.unwrap(), 429, "redeem_limited").await;
    for group in 1..=8 {
        let ip = format!("192.0.2.{group}");
        for _ in 0..8 {
            let response = share_redeem(&h, &base, &invite, "desktop").header("cf-connecting-ip", &ip).send().await.unwrap();
            assert_error(response, 400, "invalid_invite").await;
        }
        let response = share_redeem(&h, &base, &invite, "desktop").header("cf-connecting-ip", &ip).send().await.unwrap();
        assert_eq!(response.headers()["retry-after"], "60");
        assert_error(response, 429, "redeem_limited").await;
    }
    let response = share_redeem(&h, &base, &invite, "desktop").header("cf-connecting-ip", "192.0.2.99").send().await.unwrap();
    assert_error(response, 429, "redeem_limited").await;
    h.finish().await;
}

#[derive(Default)]
struct FakeTokens {
    minted: std::sync::atomic::AtomicUsize,
    deleted: std::sync::Mutex<Vec<String>>,
    fail_delete: std::sync::atomic::AtomicBool,
    first_mint: Option<(tokio::sync::Semaphore, tokio::sync::Semaphore, bool)>,
    unblock_store_on_delete: Option<std::path::PathBuf>,
}

impl cogitator::cloudflare::ServiceTokens for FakeTokens {
    fn create<'a>(&'a self, _: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<cogitator::cloudflare::MintedToken, cogitator::cloudflare::TokenError>> + Send + 'a>> {
        Box::pin(async move {
            let id = self
                .minted
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if id == 0
                && let Some((started, resume, fail)) = &self.first_mint
            {
                started.add_permits(1);
                resume.acquire().await.unwrap().forget();
                if *fail {
                    return Err(cogitator::cloudflare::TokenError);
                }
            }
            Ok(cogitator::cloudflare::MintedToken {
                id: format!("provider-{id}"),
                access: cogitator::cloudflare::TokenAccess {
                    client_id: format!("test-client-{id}"),
                    client_secret: format!("test-secret-{id}"),
                },
            })
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<(), cogitator::cloudflare::TokenError>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(path) = &self.unblock_store_on_delete {
                std::fs::remove_dir(path).unwrap();
            }
            if self.fail_delete.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(cogitator::cloudflare::TokenError);
            }
            self.deleted.lock().unwrap().push(id.to_string());
            Ok(())
        })
    }
}

#[tokio::test]
async fn a_failed_mint_restores_the_single_use_invite() {
    use tokio::sync::Semaphore;

    let h = start("share-mint-retry", vec![]).await;
    let tokens = std::sync::Arc::new(FakeTokens {
        first_mint: Some((Semaphore::new(0), Semaphore::new(0), true)),
        ..Default::default()
    });
    let base = share_listener(&h, Some(tokens.clone())).await;
    let invite = share_invite(&h, &base, "guest", json!([])).await;
    let path = h.dir.join("keys.json");
    let stored_invite = || {
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["invites"].clone()
    };
    let original = stored_invite();
    let (started, resume, _) = tokens.first_mint.as_ref().unwrap();
    let first = tokio::spawn(share_redeem(&h, &base, &invite, "desktop").send());
    started.acquire().await.unwrap().forget();
    assert_error(
        share_redeem(&h, &base, &invite, "competing device")
            .send()
            .await
            .unwrap(),
        400,
        "invalid_invite",
    )
    .await;
    resume.add_permits(1);
    assert_error(first.await.unwrap().unwrap(), 503, "share_unavailable").await;
    assert!(stored_invite() == original);
    assert_eq!(
        share_redeem(&h, &base, &invite, "desktop")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_error(
        share_redeem(&h, &base, &invite, "replay")
            .send()
            .await
            .unwrap(),
        400,
        "invalid_invite",
    )
    .await;
    assert_eq!(tokens.minted.load(std::sync::atomic::Ordering::SeqCst), 2);
    h.finish().await;
}

#[tokio::test]
async fn a_failed_token_cleanup_leaves_the_invite_consumed() {
    use tokio::sync::Semaphore;

    let h = start("share-mint-cleanup-failed", vec![]).await;
    let temp = h.dir.join("keys.tmp");
    let tokens = std::sync::Arc::new(FakeTokens {
        fail_delete: true.into(),
        first_mint: Some((Semaphore::new(0), Semaphore::new(0), false)),
        unblock_store_on_delete: Some(temp.clone()),
        ..Default::default()
    });
    let base = share_listener(&h, Some(tokens.clone())).await;
    let invite = share_invite(&h, &base, "guest", json!([])).await;
    let (started, resume, _) = tokens.first_mint.as_ref().unwrap();
    let redeem = tokio::spawn(share_redeem(&h, &base, &invite, "desktop").send());
    started.acquire().await.unwrap().forget();
    std::fs::create_dir(&temp).unwrap();
    resume.add_permits(1);
    let response = redeem.await.unwrap().unwrap();
    assert_eq!(response.status(), 503);
    let value: Value = response.json().await.unwrap();
    assert_eq!(value["error"]["code"], "share_unavailable");
    assert_eq!(
        value["error"]["message"],
        "device setup failed and the owner must issue a new invite"
    );
    assert!(!temp.exists());
    let store = KeyStore::open(&h.dir.join("keys.json")).unwrap();
    assert_eq!(store.devices(store.share_id("guest").unwrap()).count(), 0);
    assert_error(
        share_redeem(&h, &base, &invite, "desktop")
            .send()
            .await
            .unwrap(),
        400,
        "invalid_invite",
    )
    .await;
    assert_eq!(tokens.minted.load(std::sync::atomic::Ordering::SeqCst), 1);
    h.finish().await;
}

#[tokio::test]
async fn redeem_cleans_up_the_mint_and_leaves_no_invite_after_person_removal() {
    use tokio::sync::Semaphore;

    let h = start("share-mint-revoked", vec![]).await;
    let tokens = std::sync::Arc::new(FakeTokens {
        first_mint: Some((Semaphore::new(0), Semaphore::new(0), false)),
        ..Default::default()
    });
    let base = share_listener(&h, Some(tokens.clone())).await;
    let invite = share_invite(&h, &base, "guest", json!([])).await;
    let path = h.dir.join("keys.json");
    let stored_invite = || {
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["invites"].clone()
    };
    let (started, resume, _) = tokens.first_mint.as_ref().unwrap();
    let redeem = tokio::spawn(share_redeem(&h, &base, &invite, "desktop").send());
    started.acquire().await.unwrap().forget();
    let revoke = h
        .client
        .delete(format!("{base}/api/v1/shares/guest"))
        .bearer_auth(&h.manage)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke.status(), 204);
    resume.add_permits(1);
    assert_error(redeem.await.unwrap().unwrap(), 503, "share_unavailable").await;
    assert_eq!(stored_invite(), json!([]));
    assert_eq!(*tokens.deleted.lock().unwrap(), ["provider-0"]);
    share_invite(&h, &base, "guest", json!([])).await;
    assert_error(
        share_redeem(&h, &base, &invite, "desktop")
            .send()
            .await
            .unwrap(),
        400,
        "invalid_invite",
    )
    .await;
    h.finish().await;
}

#[tokio::test]
async fn share_invites_reject_existing_person_grants_and_duplicate_grants() {
    let h = start("share-invite-grants", vec![]).await;
    let base = share_listener(&h, None).await;
    let request = |body: Value| {
        h.client
            .post(format!("{base}/api/v1/shares/invites"))
            .bearer_auth(&h.manage)
            .json(&body)
    };
    let grant = json!({"id": "chat", "kind": "role"});
    let duplicate = request(json!({"person": "guest", "grants": [grant, grant]}))
        .send()
        .await
        .unwrap();
    assert_error(duplicate, 400, "invalid_share_input").await;
    share_invite(&h, &base, "guest", json!([grant])).await;
    let conflict = request(json!({"person": "guest", "grants": [grant]}))
        .send()
        .await
        .unwrap();
    assert_error(conflict, 400, "existing_person_grants").await;
    assert_eq!(
        request(json!({"person": "guest"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    share_invite(&h, &base, "guest", json!([])).await;
    h.finish().await;
}

#[tokio::test]
async fn share_devices_follow_grant_edits_and_revoke_service_tokens() {
    let h = start_with("share-devices", vec![engine("local", 1000, 1, 600), engine("other", 1000, 1, 600)], vec![role("chat", &["local"])]).await;
    let tokens = std::sync::Arc::new(FakeTokens::default());
    let base = share_listener(&h, Some(tokens.clone())).await;
    let grants = json!([{"id": "chat", "kind": "role"}]);
    let first = share_invite(&h, &base, "guest", grants).await;
    let second = share_invite(&h, &base, "guest", json!([])).await;
    assert_eq!(tokens.minted.load(std::sync::atomic::Ordering::SeqCst), 0);
    let laptop: Value = share_redeem(&h, &base, &first, "laptop").send().await.unwrap().json().await.unwrap();
    let desktop: Value = share_redeem(&h, &base, &second, "desktop").send().await.unwrap().json().await.unwrap();
    let third = share_invite(&h, &base, "guest", json!([])).await;
    let tablet: Value = share_redeem(&h, &base, &third, "tablet").send().await.unwrap().json().await.unwrap();
    let key = |device: &Value| device["key"].as_str().unwrap().to_string();
    assert_eq!(laptop["access"]["client_id"], "test-client-0");
    assert!(laptop["access"]["client_secret"].as_str().unwrap() == "test-secret-0");
    assert!(desktop["access"]["client_secret"].as_str().unwrap() == "test-secret-1");
    let disk = std::fs::read_to_string(h.dir.join("keys.json")).unwrap();
    assert!(disk.contains("provider-0"));
    assert!(!disk.contains("test-client") && !disk.contains("test-secret") && !disk.contains(&key(&laptop)));
    let chat = |model: &str, key: String| h.client.post(format!("{base}/v1/chat/completions"))
        .bearer_auth(key).json(&json!({"model": model, "messages": []}));
    let answer = chat("chat", key(&laptop)).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    assert_eq!(answer.headers()["x-cogitator-model"], "local");
    assert_error(chat("local", key(&laptop)).send().await.unwrap(), 403, "model_not_shared").await;
    let path = "/api/v1/shares";
    let listed = share_get(&h, &base, &h.manage, path).await;
    let person = listed["shares"][0]["id"].as_str().unwrap();
    let device = listed["shares"][0]["devices"][0]["id"].as_str().unwrap();
    assert!(listed["shares"][0]["devices"][0]["last_seen"].is_u64());
    assert_eq!(listed["shares"][0]["usage"][0]["last_24h"], 1);
    assert_eq!(listed["shares"][0]["usage"][0]["last_7d"], 1);
    let chat_request = chat("chat", key(&laptop)).header("x-augur-summary", "private-content-marker")
        .json(&json!({"model": "chat", "messages": [{"role": "user", "content": "private-content-marker"}]}));
    assert_eq!(chat_request.send().await.unwrap().status(), 200);
    assert!(!serde_json::to_string(&h.manager.jobs().unwrap().page(0).unwrap()).unwrap().contains("private-content-marker"));
    for (method, path) in [
        ("GET", path.to_string()), ("POST", format!("{path}/invites")),
        ("GET", format!("{path}/requests")), ("PUT", format!("{path}/{person}/grants")),
        ("DELETE", format!("{path}/{person}/devices/{device}")), ("DELETE", format!("{path}/{person}")),
        ("POST", format!("{path}/requests/example/approve")), ("POST", format!("{path}/requests/example/deny")),
    ] {
        let response = h.client.request(method.parse().unwrap(), format!("{base}{path}")).bearer_auth(key(&laptop)).send().await.unwrap();
        assert_error(response, 403, "insufficient_scope").await;
    }
    let response = h.client.put(format!("{base}{path}/{person}/grants")).bearer_auth(&h.manage)
        .json(&json!({"grants": [{"id": "other", "kind": "model", "class": "normal"}]})).send().await.unwrap();
    assert_eq!(response.status(), 204);
    for device in [&laptop, &desktop] {
        assert_error(chat("chat", key(device)).send().await.unwrap(), 403, "model_not_shared").await;
        assert_eq!(chat("other", key(device)).send().await.unwrap().status(), 200);
    }

    let me = format!("{base}/v1/cogitator/share/me");
    assert_eq!(h.client.delete(&me).bearer_auth(key(&laptop)).send().await.unwrap().status(), 204);
    assert_error(h.client.get(&me).bearer_auth(key(&laptop)).send().await.unwrap(), 401, "invalid_key").await;
    assert_eq!(h.client.get(&me).bearer_auth(key(&desktop)).send().await.unwrap().status(), 200);
    assert_eq!(*tokens.deleted.lock().unwrap(), ["provider-0"]);

    let delete = format!("{base}{path}/{person}/devices/{}", listed["shares"][0]["devices"][1]["id"].as_str().unwrap());
    tokens.fail_delete.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_error(h.client.delete(&delete).bearer_auth(&h.manage).send().await.unwrap(), 503, "token_delete_failed").await;
    assert_error(h.client.get(&me).bearer_auth(key(&desktop)).send().await.unwrap(), 401, "invalid_key").await;
    tokens.fail_delete.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.client.delete(&delete).bearer_auth(&h.manage).send().await.unwrap().status(), 204);
    assert_eq!(h.client.delete(format!("{base}{path}/{person}")).bearer_auth(&h.manage).send().await.unwrap().status(), 204);
    assert_error(h.client.get(&me).bearer_auth(key(&tablet)).send().await.unwrap(), 401, "invalid_key").await;
    assert_eq!(*tokens.deleted.lock().unwrap(), ["provider-0", "provider-1", "provider-2"]);
    h.finish().await;
}

#[tokio::test]
async fn an_exact_share_grant_cannot_enter_a_role_with_the_same_name() {
    let h = start_with("share-exact", vec![engine("chat", 1000, 1, 600), engine("private", 1000, 1, 600)],
        vec![role("chat", &["private", "chat"])]).await;
    let base = share_listener(&h, None).await;
    let invite = share_invite(&h, &base, "guest", json!([{"id": "chat", "kind": "model"}])).await;
    let data: Value = share_redeem(&h, &base, &invite, "desktop").send().await.unwrap().json().await.unwrap();
    let key = data["key"].as_str().unwrap();
    let response = h.chat_as(key, "chat").await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-model"], "chat");
    assert!(!h.manager.is_loaded("private"));
    h.finish().await;
}

#[tokio::test]
async fn a_same_named_model_grant_overrides_the_role_target_and_class() {
    let h = start_with(
        "share-exact-preference",
        vec![
            engine("chat", 4000, 1, 600),
            engine("private", 4000, 1, 600),
        ],
        vec![role("chat", &["private", "chat"])],
    )
    .await;
    let base = share_listener(&h, None).await;
    let invite = share_invite(
        &h,
        &base,
        "guest",
        json!([
            {"id": "chat", "kind": "role", "class": "low"},
            {"id": "chat", "kind": "model", "class": "normal"},
        ]),
    )
    .await;
    let bundle: Value = share_redeem(&h, &base, &invite, "desktop")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(h.chat("private", json!({})).await.status(), 200);
    let response = h.chat_as(bundle["key"].as_str().unwrap(), "chat").await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-model"], "chat");
    assert!(!h.manager.is_loaded("private"));
    h.finish().await;
}

#[tokio::test]
async fn a_share_grant_allows_multipart_image_edits_for_its_model() {
    let h = start("share-image-edit", vec![engine("editor", 1000, 1, 600)]).await;
    let guest = KeyStore::open(&h.dir.join("keys.json"))
        .unwrap()
        .create_share("guest", vec![shared_model("editor", Class::Low)])
        .unwrap();
    let request = |models: &[&str]| {
        let mut form = reqwest::multipart::Form::new().part(
            "image",
            reqwest::multipart::Part::text("fake image").file_name("image.png"),
        );
        for model in models {
            form = form.text("model", model.to_string());
        }
        h.client
            .post(format!("{}/v1/images/edits", h.base))
            .bearer_auth(&guest)
            .multipart(form)
    };
    for models in [&["private"][..], &["editor", "private"][..]] {
        assert_error(
            request(models).send().await.unwrap(),
            403,
            "model_not_shared",
        )
        .await;
    }
    let response = request(&["editor"]).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-model"], "editor");
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"model": "editor", "image": "fake image"})
    );
    h.finish().await;
}

#[tokio::test]
async fn share_requests_cap_pending_across_devices_and_keep_decisions_private() {
    let h = start_with("share-requests", vec![engine("local", 1000, 1, 600)], vec![role("chat", &["local"])]).await;
    let base = share_listener(&h, None).await;
    let mut keys = Vec::new();
    for (person, device) in [("guest", "desktop"), ("guest", "laptop"), ("someone else", "phone")] {
        let invite = share_invite(&h, &base, person, json!([])).await;
        let bundle: Value = share_redeem(&h, &base, &invite, device).send().await.unwrap().json().await.unwrap();
        keys.push(bundle["key"].as_str().unwrap().to_string());
    }
    let path = "/v1/cogitator/share/requests";
    let request = |key: &str, want: &str| h.client.post(format!("{base}{path}"))
        .bearer_auth(key).json(&json!({"want": want, "note": "please"}));
    let mut ids = Vec::new();
    for (i, want) in ["chat", "model:local", "custom request", "another request", "one more"].iter().enumerate() {
        let response = request(&keys[i % 2], want).send().await.unwrap();
        assert_eq!(response.status(), 201);
        let entry: Value = response.json().await.unwrap();
        assert_eq!(entry["state"], "pending");
        ids.push(entry["id"].as_str().unwrap().to_string());
    }
    assert_error(request(&keys[1], "sixth").send().await.unwrap(), 409, "too_many_requests").await;
    assert_eq!(share_get(&h, &base, &keys[0], path).await["requests"].as_array().unwrap().len(), 5);
    assert_eq!(share_get(&h, &base, &keys[2], path).await["requests"], json!([]));
    let owner = "/api/v1/shares/requests";
    let rows = share_get(&h, &base, &h.manage, owner).await;
    assert_eq!(rows["requests"][0]["person"], "guest");
    let decision = |id: &str, how: &str, body: Value| h.client.post(format!("{base}{owner}/{id}/{how}"))
        .bearer_auth(&h.manage).json(&body);
    let approved: Value = decision(&ids[0], "approve", json!({})).send().await.unwrap().json().await.unwrap();
    assert_eq!(approved["state"], "approved");
    assert_eq!(approved["grant"]["class"], "low");
    let denied: Value = decision(&ids[1], "deny", json!({"note": "use chat"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(denied["state"], "denied");
    assert_eq!(denied["owner_note"], "use chat");
    assert_error(decision(&ids[2], "approve", json!({})).send().await.unwrap(), 400, "invalid_share_input").await;
    let approved: Value = decision(&ids[2], "approve", json!({"class": "normal", "grant": {"id": "local", "kind": "model"}}))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(approved["grant"]["class"], "normal");
    assert_error(decision(&ids[0], "deny", json!({})).send().await.unwrap(), 404, "request_not_found").await;
    assert_error(request(&keys[1], "chat").send().await.unwrap(), 409, "already_granted").await;
    assert_eq!(request(&keys[1], "sixth").send().await.unwrap().status(), 201);
    let me = share_get(&h, &base, &keys[1], "/v1/cogitator/share/me").await;
    assert_eq!(me["grants"], json!([{"id": "chat", "kind": "role", "class": "low"}, {"id": "local", "kind": "model", "class": "normal"}]));
    h.finish().await;
}

#[tokio::test]
async fn share_status_reports_loading_busy_and_backup_without_host_details() {
    let mut primary = engine("private-primary", 5000, 1, 600);
    primary.args[5] = "1600".into();
    let h = start_with("share-status", vec![primary, engine("private-backup", 1000, 1, 600), engine("other", 3000, 1, 600)],
        vec![role("chat", &["private-primary", "private-backup"])]).await;
    let guest = KeyStore::open(&h.dir.join("keys.json")).unwrap().create_share("guest", vec![
        shared_model("chat", Class::Low), shared_model("private-primary", Class::Low), shared_model("absent", Class::Low),
    ]).unwrap();
    let me = || share_get(&h, &h.base, &guest, "/v1/cogitator/share/me");
    let initial = me().await;
    assert_eq!(initial["status"][0]["state"], "ready");
    assert_eq!(initial["status"][2]["state"], "unavailable");
    let work = slow_chat(&h, &h.infer, "private-primary", 1200);
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if me().await["status"][1]["state"] == "loading" { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if me().await["status"][1]["state"] == "busy" { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    assert_eq!(work.await.unwrap().status(), 200);
    assert_eq!(me().await["status"][1]["state"], "ready");
    assert_eq!(h.manager.unload("private-primary").await, cogitator::manager::Unload::Done);
    assert_eq!(h.chat("other", json!({})).await.status(), 200);
    let backup = me().await;
    assert_eq!(backup["status"][0], json!({"id": "chat", "kind": "role", "state": "ready", "serving": "backup", "detail": "can serve requests"}));
    assert_eq!(backup["status"][1]["state"], "busy");
    assert_eq!(backup["status"][1]["detail"], "temporarily busy");
    assert_error(h.chat_as(&guest, "private-primary").await, 503, "deferred").await;
    assert!(!backup.to_string().contains("private-backup"));
    let response = h.chat_as(&guest, "chat").await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cogitator-model"], "private-backup");
    h.finish().await;
}

/// A peer that answers chat requests with `content`, and keeps the bodies it was sent.
async fn chat_peer(name: &str, content: &'static str) -> (cogitator_core::config::PeerConfig, std::sync::Arc<std::sync::Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    use axum::{Json, Router, routing::{get, post}};
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = calls.clone();
    let router = Router::new()
        .route("/v1/models", get(|| async { Json(json!({"data": [{"id": "seer"}]})) }))
        .route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
            seen.lock().unwrap().push(body);
            async move { Json(json!({"choices": [{"index": 0, "finish_reason": "length", "message": {"role": "assistant", "content": content, "reasoning_content": "thinking"}}]})) }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (cogitator_core::config::PeerConfig { name: name.into(), url, urls: Vec::new(), key: None, key_file: None }, calls, server)
}

#[tokio::test]
async fn an_empty_answer_goes_to_the_next_member_and_fails_when_every_member_is_empty() {
    let (blank, blank_calls, blank_server) = chat_peer("blank", "  ").await;
    let (full, full_calls, full_server) = chat_peer("full", "a red circle").await;
    let mut describe = role("describe", &["seer@blank", "seer@full"]);
    describe.body_defaults.insert("chat_template_kwargs".into(), json!({"enable_thinking": false}));
    let only = role("mute", &["seer@blank"]);
    let h = node("empty-reply", "front", vec![], vec![describe, only], vec![blank, full]).await;
    for id in ["seer@blank", "seer@full"] { wait_for_peer_models(&h, id).await; }

    let resp = h.chat("describe", json!({})).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-cogitator-host"], "full");
    assert_eq!(resp.headers()["x-cogitator-chain-position"], "2/2");
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "a red circle");
    // The role's default reaches every member, and a caller's own value is left alone.
    assert_eq!(blank_calls.lock().unwrap()[0]["chat_template_kwargs"], json!({"enable_thinking": false}));
    assert_eq!(full_calls.lock().unwrap()[0]["chat_template_kwargs"], json!({"enable_thinking": false}));
    let resp = h.chat("describe", json!({"chat_template_kwargs": {"enable_thinking": true}})).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(full_calls.lock().unwrap()[1]["chat_template_kwargs"], json!({"enable_thinking": true}));

    assert_error(h.chat("mute", json!({})).await, 502, "empty_reply").await;
    // A streamed answer is passed through as it arrives, and a model asked for by name is not judged.
    assert_eq!(h.chat("mute", json!({"stream": true})).await.status(), 200);
    assert_eq!(h.chat("seer@blank", json!({})).await.status(), 200);

    h.finish().await;
    blank_server.abort();
    full_server.abort();
}

#[tokio::test]
async fn a_long_embedding_array_is_handed_out_in_batches_to_whichever_member_is_free() {
    let slow = embedding_peer("a", "same", 300).await;
    let fast = embedding_peer("b", "same", 1).await;
    let pool = RoleConfig { spread: true, ..role("embed", &["vectors@a", "vectors@b"]) };
    let h = node("embedding-batches", "front", vec![], vec![pool], vec![slow.config.clone(), fast.config.clone()]).await;
    for id in ["vectors@a", "vectors@b"] { wait_for_peer_models(&h, id).await; }
    let input: Vec<String> = (0..200).map(|i| i.to_string()).collect();
    let response = h.client.post(format!("{}/v1/embeddings", h.base)).bearer_auth(&h.low).json(&json!({"model": "embed", "input": input})).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    let rows = body["data"].as_array().unwrap();
    assert_eq!(rows.len(), 200);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["index"], i);
        assert_eq!(row["embedding"][0], i);
    }
    let sizes = |peer: &EmbeddingPeer| peer.calls.lock().unwrap().iter().map(|c| c["body"]["input"].as_array().unwrap().len()).collect::<Vec<_>>();
    let (slow_sizes, fast_sizes) = (sizes(&slow), sizes(&fast));
    assert!(fast_sizes.len() > slow_sizes.len(), "{slow_sizes:?} {fast_sizes:?}");
    assert!(slow_sizes.iter().chain(&fast_sizes).all(|n| *n <= 32));
    assert_eq!(slow_sizes.iter().chain(&fast_sizes).sum::<usize>(), 200);
    h.finish().await;
    for peer in [slow, fast] { peer.server.abort(); }
}
