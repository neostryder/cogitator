//! Memory leases end to end: a program asks for video memory, engines are unloaded to make room, and they come back
//! afterward.

use cogitator::client::Gateway;
use cogitator::gate::{Gate, Sample, Sensors};
use cogitator::{gateway, lease_run, mcp};
use cogitator::manager::{LeaseError, LeaseRequest, Manager};
use cogitator_core::config::{Config, EngineConfig, GateConfig, LeaseConfig, LedgerConfig};
use cogitator_core::keys::{Class, KeyStore, Scope};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Node {
    base: String,
    infer: String,
    manage: String,
    client: reqwest::Client,
    manager: Arc<Manager>,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn engine(id: &str, mb: u64) -> EngineConfig {
    serde_json::from_value(json!({
        "id": id,
        "command": env!("CARGO_BIN_EXE_fake_engine"),
        "args": ["--port", "${PORT}", "--name", id, "--startup-delay-ms", "100"],
        "port": free_port(),
        "memory_mb": mb,
        "idle_ttl_secs": 600,
        "health_path": "/health",
        "startup_timeout_secs": 10,
    }))
    .unwrap()
}

/// 8000 MB with a 1000 MB floor, so the ledger's budget is 7000 MB.
fn config(dir: &Path, engines: Vec<EngineConfig>) -> Config {
    Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.to_path_buf(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000, preempt_drain_secs: 1, cap_percent: None, warm: Vec::new() },
        engines,
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: free_port(),
        gate: None,
        media: None,
        sd: None,
        access: None,
        lease: LeaseConfig { default_ttl_secs: 120, max_hold_secs: 3600, max_wait_secs: 30, restore_delay_secs: 1 },
        sharing: Default::default(),
    }
}

fn data_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cog-lease-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_tasks(manager: &Arc<Manager>) {
    cogitator::manager::spawn_idle_sweeper(manager.clone());
    cogitator::manager::spawn_resident_watchdog(manager.clone());
    cogitator::manager::spawn_warm_keeper(manager.clone());
    cogitator::manager::spawn_lease_keeper(manager.clone());
    cogitator::manager::spawn_gate_watch(manager.clone());
}

async fn node(tag: &str, engines: Vec<EngineConfig>, gate: Option<Arc<Gate>>) -> Node {
    let dir = data_dir(tag);
    let cfg = config(&dir, engines);
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let infer = store.create("test-infer", Scope::Infer).unwrap();
    let manage = store.create("test-manage", Scope::Manage).unwrap();
    let manager = Manager::with_gate(&cfg, gate);
    spawn_tasks(&manager);
    let state = gateway::app_state(manager.clone(), keys_path).unwrap().without_share_request_notifications();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = state.with_listen(&listener.local_addr().unwrap().to_string());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Node { base, infer, manage, client: reqwest::Client::new(), manager }
}

impl Node {
    async fn chat(&self, model: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(&self.infer)
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap()
    }

    /// Loads the engines in the order given, so the first is the longest unused.
    async fn load(&self, ids: &[&str]) {
        for id in ids {
            assert_eq!(self.chat(id).await.status(), 200, "{id} did not load");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let resp = self.client.post(format!("{}{path}", self.base)).bearer_auth(&self.manage).json(&body).send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    async fn lease(&self, body: Value) -> Value {
        let (status, lease) = self.post("/api/v1/lease", body).await;
        assert_eq!(status, 200, "{lease}");
        lease
    }

    async fn release(&self, lease: &Value) {
        let (status, body) = self.post(&format!("/api/v1/lease/{}/release", lease["id"].as_str().unwrap()), json!({})).await;
        assert_eq!(status, 200, "{body}");
    }

    async fn leases(&self) -> Value {
        self.client.get(format!("{}/api/v1/lease", self.base)).bearer_auth(&self.manage).send().await.unwrap().json().await.unwrap()
    }
}

async fn until(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_lease_unloads_what_it_needs_and_a_release_brings_it_back() {
    let n = node("grant", vec![engine("big", 4000), engine("small", 2000)], None).await;
    n.load(&["big", "small"]).await;

    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 4000, "reason": "a render"})).await;
    assert_eq!(lease["evicted"], json!(["big"]));
    assert!(!n.manager.is_loaded("big") && n.manager.is_loaded("small"));
    assert_eq!(n.leases().await["set_aside_mb"], 4000);

    // `small` fits beside the lease and answers 200. `big` does not fit, so it gets the same `gate_closed` 503 as on
    // any full machine.
    assert_eq!(n.chat("small").await.status(), 200);
    let refused = n.chat("big").await;
    assert_eq!(refused.status(), 503);
    assert_eq!(refused.headers()["x-cogitator-error"], "gate_closed");
    assert!(refused.text().await.unwrap().contains("Renderer"));

    n.release(&lease).await;
    until("the engine to come back", 15, || n.manager.is_loaded("big") && n.manager.lease_status().restore.is_empty()).await;
    assert!(n.manager.is_loaded("small"));
    assert_eq!(n.leases().await, json!({"leases": [], "restore": [], "set_aside_mb": 0}));
}

#[tokio::test]
async fn pinned_and_always_on_engines_make_room_and_return() {
    let mut pinned = engine("pinned", 3000);
    pinned.pinned = true;
    let mut resident = engine("resident", 3000);
    resident.resident = true;
    let n = node("pinned", vec![pinned, resident], None).await;
    n.load(&["pinned"]).await;
    until("the always-on engine to start", 15, || n.manager.is_loaded("resident")).await;

    let lease = n.lease(json!({"holder": "Trainer", "vram_mb": 6000})).await;
    assert_eq!(lease["evicted"], json!(["resident", "pinned"]));
    // The always-on watchdog runs every five seconds and must not take the memory back.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(n.manager.loaded_ids().is_empty());

    n.release(&lease).await;
    until("both engines to come back", 30, || n.manager.is_loaded("resident") && n.manager.is_loaded("pinned")).await;
}

#[tokio::test]
async fn a_request_that_cannot_be_met_unloads_nothing() {
    let mut busy_free = engine("kept", 4000);
    busy_free.priority = 1;
    let n = node("refused", vec![busy_free, engine("other", 2000)], None).await;
    n.load(&["kept", "other"]).await;

    let (status, body) = n.post("/api/v1/lease", json!({"holder": "Renderer", "vram_mb": 8000})).await;
    assert_eq!((status, body["error"]["code"].as_str()), (409, Some("lease_refused")), "{body}");
    let (status, _) = n.post("/api/v1/lease", json!({"holder": "Renderer", "vram_mb": 6000, "keep": ["kept"]})).await;
    assert_eq!(status, 409);
    assert!(n.manager.is_loaded("kept") && n.manager.is_loaded("other"));
    assert_eq!(n.leases().await["leases"], json!([]));
}

#[tokio::test]
async fn bad_requests_are_named_and_need_a_manage_key() {
    let n = node("invalid", vec![engine("a", 1000)], None).await;
    for body in [json!({"holder": "", "vram_mb": 1}), json!({"holder": "x"}), json!({"holder": "x", "vram_mb": 1, "ttl_secs": 0}), json!({"holder": "x", "vram_mb": 1, "surprise": true})] {
        assert_eq!(n.post("/api/v1/lease", body.clone()).await.0, 400, "{body}");
    }
    assert_eq!(n.post("/api/v1/lease/nothing/release", json!({})).await.0, 404);
    assert_eq!(n.post("/api/v1/lease/nothing/renew", json!({})).await.0, 404);
    let denied = n.client.post(format!("{}/api/v1/lease", n.base)).bearer_auth(&n.infer).json(&json!({"holder": "x", "vram_mb": 1})).send().await.unwrap();
    assert_eq!(denied.status(), 403);
}

#[tokio::test]
async fn a_lease_ends_when_its_time_runs_out() {
    let n = node("expiry", vec![engine("a", 4000)], None).await;
    n.load(&["a"]).await;
    n.lease(json!({"holder": "Forgetful", "vram_mb": 5000, "ttl_secs": 1})).await;
    assert!(!n.manager.is_loaded("a"));
    until("the engine to come back", 15, || n.manager.is_loaded("a")).await;
    assert_eq!(n.leases().await["leases"], json!([]));
}

#[tokio::test]
async fn a_renewal_extends_and_can_only_shrink() {
    let n = node("renew", vec![engine("a", 4000)], None).await;
    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 5000, "ttl_secs": 5})).await;
    let renew = format!("/api/v1/lease/{}/renew", lease["id"].as_str().unwrap());
    assert_eq!(n.post(&renew, json!({"vram_mb": 6000})).await.0, 400);
    assert_eq!(n.chat("a").await.status(), 503);

    let (status, renewed) = n.post(&renew, json!({"ttl_secs": 60, "vram_mb": 3000})).await;
    assert_eq!((status, renewed["vram_mb"].as_u64()), (200, Some(3000)));
    assert_eq!(n.chat("a").await.status(), 200);
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(n.leases().await["leases"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_lease_ends_when_its_process_exits() {
    let n = node("crash", vec![engine("a", 4000)], None).await;
    n.load(&["a"]).await;
    let mut doomed = std::process::Command::new(env!("CARGO_BIN_EXE_fake_engine")).args(["--port", &free_port().to_string(), "--name", "doomed"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    n.lease(json!({"holder": "Living", "vram_mb": 1000, "pid": std::process::id()})).await;
    n.lease(json!({"holder": "Crashed", "vram_mb": 4000, "pid": doomed.id()})).await;
    doomed.kill().unwrap();
    doomed.wait().unwrap();
    drop(doomed);

    until("the dead process's lease to end", 15, || n.manager.lease_status().leases.len() == 1).await;
    assert_eq!(n.manager.lease_status().leases[0].lease.holder, "Living");
    until("the engine to come back", 15, || n.manager.is_loaded("a")).await;
}

#[tokio::test]
async fn leases_add_up_and_each_release_gives_back_its_own_share() {
    let n = node("overlap", vec![engine("a", 2000)], None).await;
    let first = n.lease(json!({"holder": "One", "vram_mb": 3000})).await;
    let second = n.lease(json!({"holder": "Two", "vram_mb": 3000})).await;
    assert_eq!(n.post("/api/v1/lease", json!({"holder": "Three", "vram_mb": 2000})).await.0, 409);
    assert_eq!(n.chat("a").await.status(), 503);
    n.release(&first).await;
    assert_eq!(n.chat("a").await.status(), 200);
    n.release(&second).await;
    assert_eq!(n.leases().await["set_aside_mb"], 0);
}

#[tokio::test]
async fn a_waiting_request_is_granted_when_the_memory_comes_free() {
    let n = node("waiting", vec![engine("a", 2000)], None).await;
    let first = n.lease(json!({"holder": "One", "vram_mb": 6000})).await;
    let release = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        n.release(&first).await;
    };
    let (second, ()) = tokio::join!(n.lease(json!({"holder": "Two", "vram_mb": 6000, "wait_secs": 20})), release);
    assert_eq!(second["holder"], "Two");
}

#[tokio::test]
async fn unloading_or_yielding_by_hand_cancels_the_restore() {
    let n = node("byhand", vec![engine("a", 3000), engine("b", 3000)], None).await;
    n.load(&["a", "b"]).await;
    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 7000})).await;
    assert_eq!(lease["evicted"], json!(["a", "b"]));
    n.post("/api/v1/unload", json!({"model": "a"})).await;
    n.release(&lease).await;
    until("the other engine to come back", 15, || n.manager.is_loaded("b")).await;
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(!n.manager.is_loaded("a"));
    assert_eq!(n.leases().await["restore"], json!([]));
}

#[tokio::test]
async fn a_lease_and_its_restore_list_survive_a_restart() {
    let dir = data_dir("restart");
    let cfg = config(&dir, vec![engine("a", 4000)]);
    let first = Manager::with_gate(&cfg, None);
    drop(first.ensure_loaded("a", Class::Normal).await.unwrap());
    let lease = first.request_lease(LeaseRequest { holder: "Renderer".into(), vram_mb: 5000, ..Default::default() }).await.unwrap();
    assert_eq!(lease.evicted, ["a"]);
    first.shutdown().await;

    let second = Manager::with_gate(&cfg, None);
    spawn_tasks(&second);
    let status = second.lease_status();
    assert_eq!((status.leases.len(), status.set_aside_mb), (1, 5000));
    assert!(matches!(second.request_lease(LeaseRequest { holder: "Other".into(), vram_mb: 3000, ..Default::default() }).await, Err(LeaseError::Refused { .. })));
    second.release_lease(&lease.id).unwrap();
    until("the engine to come back", 15, || second.is_loaded("a")).await;
}

struct Dial(Arc<Mutex<Sample>>);

impl Sensors for Dial {
    fn sample(&self, _games: &[String]) -> Sample {
        self.0.lock().unwrap().clone()
    }
}

fn gate(vram_free_mb: u64) -> (Arc<Gate>, Arc<Mutex<Sample>>) {
    let dial = Arc::new(Mutex::new(Sample { idle_secs: 900, vram_total_mb: Some(8000), vram_free_mb: Some(vram_free_mb), vram_cogitator_mb: Some(0), ..Default::default() }));
    let cfg = GateConfig { vram_headroom_mb: 500, game_holdoff_secs: 0, notify: false, pressure_shed: false, games: vec!["Game.exe".into()], ..Default::default() };
    (Arc::new(Gate::with_sensors(cfg, Box::new(Dial(dial.clone())))), dial)
}

/// Keeps the sensors in step with engine `a`, which holds 4000 MB while it is loaded. Other programs hold the rest.
fn mirror(n: &Node, dial: &Arc<Mutex<Sample>>) {
    let (manager, dial) = (n.manager.clone(), dial.clone());
    tokio::spawn(async move {
        loop {
            let freed = if manager.is_loaded("a") { 0 } else { 4000 };
            dial.lock().unwrap().vram_free_mb = Some(3000 + freed);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
}

#[tokio::test]
async fn a_lease_is_granted_on_measured_free_memory() {
    let (gate, dial) = gate(3000);
    let n = node("measured", vec![engine("a", 4000)], Some(gate)).await;
    n.load(&["a"]).await;
    mirror(&n, &dial);
    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 6000})).await;
    assert_eq!(lease["evicted"], json!(["a"]));
}

#[tokio::test]
async fn memory_the_sensors_never_free_refuses_the_lease_and_restores() {
    let (gate, dial) = gate(3000);
    let n = node("stuck", vec![engine("a", 4000)], Some(gate)).await;
    n.load(&["a"]).await;
    let (status, body) = n.post("/api/v1/lease", json!({"holder": "Renderer", "vram_mb": 6000})).await;
    assert_eq!(status, 409, "{body}");
    assert!(!n.manager.is_loaded("a"));
    dial.lock().unwrap().vram_free_mb = Some(7000);
    until("the engine to come back", 30, || n.manager.is_loaded("a")).await;
}

#[tokio::test]
async fn a_game_asks_for_the_memory_back_and_delays_the_restore() {
    let (gate, dial) = gate(3000);
    let n = node("game", vec![engine("a", 4000)], Some(gate)).await;
    n.load(&["a"]).await;
    mirror(&n, &dial);
    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 6000})).await;
    assert!(!n.manager.is_loaded("a"));

    dial.lock().unwrap().games = vec!["Game.exe".into()];
    until("the lease to be marked", 15, || n.manager.lease_status().leases[0].lease.wanted_back.is_some()).await;
    assert_eq!(n.post("/api/v1/lease", json!({"holder": "Other", "vram_mb": 100})).await.0, 409);
    assert_eq!(n.post(&format!("/api/v1/lease/{}/renew", lease["id"].as_str().unwrap()), json!({})).await.0, 409);
    n.release(&lease).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!n.manager.is_loaded("a"));

    dial.lock().unwrap().games = Vec::new();
    until("the engine to come back", 15, || n.manager.is_loaded("a")).await;
}

#[tokio::test]
async fn low_commit_keeps_new_engines_out() {
    let (gate, dial) = gate(7000);
    dial.lock().unwrap().commit_free_mb = Some(1000);
    let n = node("commit", vec![engine("a", 1000)], Some(gate)).await;
    let resp = n.chat("a").await;
    assert_eq!(resp.status(), 503);
    assert!(resp.text().await.unwrap().contains("commit"));
}

#[tokio::test]
async fn work_sent_straight_to_the_media_engine_keeps_it_loaded() {
    let media = engine("comfyui", 4000);
    let port = media.port;
    let n = node("outside", vec![media], None).await;
    n.load(&["comfyui"]).await;
    let job = json!({"prompt": {"unet": {"inputs": {"unet_name": "flux-2-klein-4b.safetensors"}}, "pos": {"inputs": {"text": "slow"}}}});
    let sent = n.client.post(format!("http://127.0.0.1:{port}/prompt")).json(&job).send().await.unwrap();
    assert_eq!(sent.status(), 200);

    assert_eq!(n.post("/api/v1/lease", json!({"holder": "Renderer", "vram_mb": 5000})).await.0, 409);
    assert!(n.manager.is_loaded("comfyui"));
    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 5000, "wait_secs": 20})).await;
    assert_eq!(lease["evicted"], json!(["comfyui"]));
}

#[tokio::test]
async fn too_much_system_memory_is_refused_before_anything_is_unloaded() {
    let n = node("ram", vec![engine("a", 2000), engine("b", 2000)], None).await;
    n.load(&["a", "b"]).await;
    let (status, body) = n.post("/api/v1/lease", json!({"holder": "Trainer", "ram_mb": 999_999_999u64})).await;
    assert_eq!(status, 409, "{body}");
    assert!(n.manager.is_loaded("a") && n.manager.is_loaded("b"));
}

/// Sensor readings that leave out an engine's memory until the engine answers, to imitate a model server that is still
/// allocating while it loads.
struct Allocating(u16);

impl Sensors for Allocating {
    fn sample(&self, _games: &[String]) -> Sample {
        let up = std::net::TcpStream::connect(("127.0.0.1", self.0)).is_ok();
        Sample { idle_secs: 900, vram_total_mb: Some(8000), vram_free_mb: Some(if up { 3000 } else { 7000 }), vram_cogitator_mb: Some(if up { 4000 } else { 0 }), ..Default::default() }
    }
}

fn gate_with(sensors: impl Sensors + 'static) -> Arc<Gate> {
    let cfg = GateConfig { vram_headroom_mb: 500, game_holdoff_secs: 0, notify: false, pressure_shed: false, ..Default::default() };
    Arc::new(Gate::with_sensors(cfg, Box::new(sensors)))
}

#[tokio::test]
async fn a_lease_asked_for_during_a_load_counts_the_loading_engine() {
    let mut slow = engine("a", 4000);
    let delay = slow.args.iter().position(|a| a == "--startup-delay-ms").unwrap() + 1;
    slow.args[delay] = "1500".into();
    let port = slow.port;
    let n = node("loading", vec![slow], Some(gate_with(Allocating(port)))).await;
    let lease = async {
        until("the load to begin", 10, || n.manager.is_loaded("a")).await;
        n.lease(json!({"holder": "Renderer", "vram_mb": 6000, "wait_secs": 20})).await
    };
    let (_, lease) = tokio::join!(n.chat("a"), lease);
    assert_eq!(lease["evicted"], json!(["a"]));
}

struct OnePool;

impl Sensors for OnePool {
    fn sample(&self, _games: &[String]) -> Sample {
        Sample { idle_secs: 900, vram_total_mb: Some(8000), vram_free_mb: Some(7000), ram_free_mb: Some(7000), ..Default::default() }
    }

    fn unified_memory(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn unified_memory_is_counted_once_for_both_figures() {
    let n = node("unified", vec![engine("a", 1000)], Some(gate_with(OnePool))).await;
    let (status, body) = n.post("/api/v1/lease", json!({"holder": "Renderer", "vram_mb": 4000, "ram_mb": 4000})).await;
    assert_eq!(status, 409, "{body}");
    n.lease(json!({"holder": "Renderer", "vram_mb": 3000, "ram_mb": 3000})).await;
    let (status, body) = n.post("/api/v1/lease", json!({"holder": "Other", "ram_mb": 1000})).await;
    assert_eq!(status, 409, "{body}");
}

/// Every process holds 6000 MB, so an engine configured for less uses more than the ledger knows.
struct Heavier;

impl Sensors for Heavier {
    fn sample(&self, _games: &[String]) -> Sample {
        Sample { idle_secs: 900, vram_total_mb: Some(8000), vram_free_mb: Some(2000), vram_cogitator_mb: Some(6000), ..Default::default() }
    }

    fn process_vram_mb(&self, _pid: u32) -> Option<u64> {
        Some(6000)
    }
}

#[tokio::test]
async fn memory_an_engine_uses_beyond_its_figure_is_not_given_away_again() {
    let n = node("beyond", vec![engine("a", 1000)], Some(gate_with(Heavier))).await;
    n.load(&["a"]).await;
    n.lease(json!({"holder": "Renderer", "vram_mb": 1000})).await;
    // 8000 less the 1000 leased, the 5000 beyond the figure, and 500 of headroom leaves 1500 of the 7000 budget.
    assert_eq!(n.leases().await["set_aside_mb"], 5500);
}

#[tokio::test]
async fn a_warm_engine_unloaded_by_hand_during_a_lease_stays_down() {
    let mut warm = engine("a", 4000);
    warm.warm = true;
    let n = node("warmhand", vec![warm], None).await;
    until("the warm engine to start", 15, || n.manager.is_loaded("a")).await;
    let lease = n.lease(json!({"holder": "Renderer", "vram_mb": 5000, "wait_secs": 10})).await;
    assert_eq!(lease["evicted"], json!(["a"]));
    n.post("/api/v1/unload", json!({"model": "a"})).await;
    n.release(&lease).await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert!(!n.manager.is_loaded("a"));
}

/// Another program's memory can grow while the named holder has taken nothing.
struct Watched {
    holder: u32,
    free: Arc<Mutex<u64>>,
}

impl Sensors for Watched {
    fn sample(&self, _games: &[String]) -> Sample {
        Sample { idle_secs: 900, vram_total_mb: Some(8000), vram_free_mb: Some(*self.free.lock().unwrap()), vram_cogitator_mb: Some(0), ..Default::default() }
    }

    fn process_vram_mb(&self, pid: u32) -> Option<u64> {
        (pid == self.holder).then_some(0)
    }
}

#[tokio::test]
async fn memory_another_program_takes_is_not_counted_as_the_named_holders() {
    let mut holder = std::process::Command::new(env!("CARGO_BIN_EXE_fake_engine")).args(["--port", &free_port().to_string()]).spawn().unwrap();
    let free = Arc::new(Mutex::new(8000));
    let n = node("holder", vec![engine("a", 1000)], Some(gate_with(Watched { holder: holder.id(), free: free.clone() }))).await;
    n.lease(json!({"holder": "Renderer", "vram_mb": 4000, "pid": holder.id()})).await;
    *free.lock().unwrap() = 6000;
    n.manager.lease_status();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let set_aside = n.leases().await["set_aside_mb"].clone();
    holder.kill().unwrap();
    holder.wait().unwrap();
    // 2000 taken by someone else and the holder's 4000 still to come leave 1500 of the 7000 budget.
    assert_eq!(set_aside, 5500);
}

impl Node {
    fn gateway(&self) -> Gateway {
        Gateway::new(&self.base, &self.manage).unwrap()
    }
}

#[tokio::test]
async fn an_agent_takes_renews_and_releases_a_lease_over_mcp() {
    let n = node("mcp", vec![engine("big", 4000), engine("small", 2000)], None).await;
    n.load(&["big", "small"]).await;
    let gw = n.gateway();

    let lease = mcp::call(&gw, "cogitator_lease_request", &json!({"holder": "Agent", "vram_mb": 4000})).await.unwrap();
    assert_eq!(lease["evicted"], json!(["big"]));
    let listed = mcp::call(&gw, "cogitator_lease_list", &json!({})).await.unwrap();
    assert_eq!(listed["leases"][0]["id"], lease["id"]);
    let ledger = gw.get("/api/v1/ledger").await.unwrap();
    // Engines wait to load again only once the lease has ended.
    assert_eq!((&ledger["leases"][0]["holder"], &ledger["restoring"]), (&json!("Agent"), &json!([])));

    let smaller = mcp::call(&gw, "cogitator_lease_renew", &json!({"id": lease["id"], "vram_mb": 1000})).await.unwrap();
    assert_eq!(smaller["vram_mb"], 1000);
    mcp::call(&gw, "cogitator_lease_release", &json!({"id": lease["id"]})).await.unwrap();
    assert!(gw.take_held().is_empty());
    assert!(mcp::call(&gw, "cogitator_lease_release", &json!({"id": "../yield"})).await.is_err());
    until("the engine to come back", 15, || n.manager.is_loaded("big")).await;
}

#[tokio::test]
async fn the_end_of_an_mcp_session_releases_only_the_leases_that_belong_to_it() {
    let n = node("session", vec![engine("small", 2000)], None).await;
    let gw = n.gateway();
    for args in [
        json!({"holder": "Mine", "vram_mb": 1000}),
        json!({"holder": "Detached", "vram_mb": 1000, "outlive_session": true}),
        json!({"holder": "Tied", "vram_mb": 1000, "pid": std::process::id()}),
    ] {
        mcp::call(&gw, "cogitator_lease_request", &args).await.unwrap();
    }
    mcp::release_held(&gw).await;
    let held: Vec<String> = n.leases().await["leases"].as_array().unwrap().iter().map(|l| l["holder"].as_str().unwrap().to_string()).collect();
    assert_eq!(held, ["Detached", "Tied"]);
}

#[tokio::test]
async fn a_refusal_over_mcp_says_who_holds_the_memory() {
    let n = node("mcp-refusal", vec![engine("small", 2000)], None).await;
    let reply = mcp::handle(&n.gateway(), &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "cogitator_lease_request", "arguments": {"holder": "Agent", "vram_mb": 8000}}}))
        .await
        .unwrap();
    assert_eq!(reply["result"]["isError"], true);
    assert!(reply["result"]["content"][0]["text"].as_str().unwrap().starts_with("409 Conflict lease_refused: "), "{reply}");
    assert!(reply["result"]["content"][1]["text"].as_str().unwrap().contains("\"holders\""), "{reply}");
}

#[tokio::test]
async fn a_process_id_that_is_not_running_is_rejected() {
    let n = node("no-pid", vec![engine("small", 2000)], None).await;
    let (status, body) = n.post("/api/v1/lease", json!({"holder": "Renderer", "vram_mb": 1000, "pid": u32::MAX - 1})).await;
    assert_eq!((status, body["error"]["code"].as_str()), (400, Some("bad_request")), "{body}");
    assert_eq!(n.leases().await["leases"], json!([]));
}

#[tokio::test]
async fn the_lease_command_returns_the_exit_code_and_gives_the_memory_back() {
    let n = node("command", vec![engine("big", 4000), engine("small", 2000)], None).await;
    n.load(&["big", "small"]).await;
    let gw = n.gateway();
    let plan = |command: &[&str]| lease_run::Plan { vram_mb: 4000, command: command.iter().map(|s| s.to_string()).collect(), ..Default::default() };
    let program = env!("CARGO_BIN_EXE_cogitator");

    assert_eq!(lease_run::run(&gw, plan(&[program, "--version"])).await.unwrap(), 0);
    assert_eq!(lease_run::run(&gw, plan(&[program, "no-such-subcommand"])).await.unwrap(), 2);
    assert!(lease_run::run(&gw, plan(&["no-such-program-to-run"])).await.is_err());
    assert_eq!(n.leases().await["leases"], json!([]));
    until("the engine to come back", 15, || n.manager.is_loaded("big")).await;
}
