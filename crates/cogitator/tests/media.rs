//! Media jobs end to end: the gateway, the queue, the manager's lease on the engine, and a pretend ComfyUI (the fake engine
//! answers ComfyUI's API on its own port, so Cogitator starts, uses and stops it exactly as it would the real one).

use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, EngineConfig, LedgerConfig, MEDIA_ENGINE_ID, MediaConfig};
use cogitator_core::keys::{Class, KeyStore, Scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Harness {
    base: String,
    infer: String,
    other: String,
    low: String,
    client: reqwest::Client,
    dir: PathBuf,
    manager: Arc<Manager>,
    comfy_port: u16,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn fake(id: &str, port: u16, memory_mb: u64, health: &str, idle_ttl_secs: u64) -> EngineConfig {
    EngineConfig {
        id: id.into(),
        command: env!("CARGO_BIN_EXE_fake_engine").into(),
        args: vec!["--port".into(), "${PORT}".into(), "--name".into(), id.into(), "--startup-delay-ms".into(), "100".into()],
        port,
        memory_mb,
        priority: 1,
        idle_ttl_secs,
        health_path: health.into(),
        startup_timeout_secs: 20,
        cwd: None,
        env: Default::default(),
        env_files: Vec::new(),
        resident: false,
        serves: Vec::new(),
        upstream_model: None,
        passthrough: false,
        elastic: false,
        status_path: None,
        body_defaults: Default::default(),
        gated: false,
    }
}

fn media_config(model_dirs: Vec<PathBuf>, keep_results_secs: u64) -> MediaConfig {
    MediaConfig {
        comfyui_dir: PathBuf::from("unused"),
        python: None,
        model_paths: None,
        model_dirs,
        port: 0,
        memory_mb: 5000,
        priority: 1,
        idle_ttl_secs: 600,
        startup_timeout_secs: 20,
        reserve_vram_gb: None,
        cache_ram_gb: None,
        keep_results_secs,
    }
}

async fn start(tag: &str) -> Harness {
    start_with(tag, true, 7 * 24 * 3600).await
}

async fn start_with(tag: &str, with_media: bool, keep_results_secs: u64) -> Harness {
    let dir = std::env::temp_dir().join(format!("cog-media-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(dir.join("models").join("diffusion")).unwrap();
    for name in ["flux-2-klein-4b.safetensors", "qwen_3_4b.safetensors", "flux2-vae.safetensors"] {
        std::fs::write(dir.join("models").join("diffusion").join(name), b"abc").unwrap();
    }
    let comfy_port = free_port();
    let mut engines = vec![fake("llm", free_port(), 4000, "/health", 600)];
    if with_media {
        engines.push(fake(MEDIA_ENGINE_ID, comfy_port, 5000, "/system_stats", 600));
    }
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000 },
        engines,
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: free_port(),
        gate: None,
        media: with_media.then(|| media_config(vec![dir.join("models")], keep_results_secs)),
    };
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let infer = store.create("forge", Scope::Infer).unwrap();
    let other = store.create("agent", Scope::Infer).unwrap();
    let low = store.create_with_class("forge-low", Scope::Infer, Class::Low).unwrap();
    let manager = Manager::new(&cfg);
    cogitator::manager::spawn_idle_sweeper(manager.clone());
    let state = gateway::app_state(manager.clone(), keys_path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, infer, other, low, client: reqwest::Client::new(), dir, manager, comfy_port }
}

impl Harness {
    async fn submit_as(&self, key: &str, body: Value) -> reqwest::Response {
        self.client.post(format!("{}/api/v1/media/jobs", self.base)).bearer_auth(key).json(&body).send().await.unwrap()
    }

    async fn submit(&self, body: Value) -> Value {
        let resp = self.submit_as(&self.infer, body).await;
        assert_eq!(resp.status(), 202, "a valid job is accepted");
        assert!(resp.headers().get("location").is_some());
        resp.json().await.unwrap()
    }

    async fn job_as(&self, key: &str, id: &str) -> reqwest::Response {
        self.client.get(format!("{}/api/v1/media/jobs/{id}", self.base)).bearer_auth(key).send().await.unwrap()
    }

    async fn job(&self, id: &str) -> Value {
        self.job_as(&self.infer, id).await.json().await.unwrap()
    }

    /// Polls until the job reaches one of `states`.
    async fn wait_for(&self, id: &str, states: &[&str], secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let job = self.job_as(&self.infer, id).await.json::<Value>().await.unwrap();
            if states.contains(&job["state"].as_str().unwrap()) {
                return job;
            }
            assert!(Instant::now() < until, "job {id} never reached {states:?}; last seen {job}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

}

#[tokio::test]
async fn a_create_job_runs_and_returns_a_picture_with_its_provenance() {
    let h = start("create").await;
    let job = h.submit(json!({"task": "create", "prompt": "a teapot", "seed": 42, "width": 512, "height": 768, "steps": 6})).await;
    assert_eq!(job["state"], "queued");
    let id = job["id"].as_str().unwrap().to_string();

    let done = h.wait_for(&id, &["done", "failed"], 30).await;
    assert_eq!(done["state"], "done", "{done}");
    let file = &done["files"][0];
    assert_eq!(file["content_type"], "image/png");
    assert_eq!(file["url"], format!("/api/v1/media/jobs/{id}/files/0"));

    let bytes = h.client.get(format!("{}{}", h.base, file["url"].as_str().unwrap())).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(bytes.headers()["content-type"], "image/png");
    let bytes = bytes.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "the result is the engine's picture, byte for byte");
    assert_eq!(file["bytes"], bytes.len());

    let p = &done["provenance"];
    assert_eq!(p["recipe"], "flux2-klein-create");
    assert_eq!(p["recipe_version"], 1);
    assert_eq!(p["seed"], 42);
    assert_eq!(p["engine"]["name"], "comfyui");
    assert_eq!(p["engine"]["version"], "fake-0.0");
    assert_eq!(p["parameters"]["width"], 512);
    assert_eq!(p["parameters"]["steps"], 6);
    assert_eq!(p["parameters"]["prompt"], "a teapot");
    let models = p["models"].as_array().unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(models[0]["file"], "flux-2-klein-4b.safetensors");
    assert_eq!(models[0]["size"], 3, "the model file's size is read from the folder that holds it");
}

#[tokio::test]
async fn model_hashes_are_filled_in_after_the_job_and_kept() {
    let h = start("hash").await;
    let id = h.submit(json!({"prompt": "x"})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["done"], 30).await;
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let job = h.job(&id).await;
        if job["provenance"]["models"].as_array().unwrap().iter().all(|m| m["sha256"] == abc) {
            break;
        }
        assert!(Instant::now() < until, "hashes never arrived: {job}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // A second job finds the hashes in the cache and has them at once.
    let second = h.submit(json!({"prompt": "y"})).await["id"].as_str().unwrap().to_string();
    let done = h.wait_for(&second, &["done"], 30).await;
    assert!(done["provenance"]["models"].as_array().unwrap().iter().all(|m| m["sha256"] == abc));
}

#[tokio::test]
async fn a_finished_job_keeps_its_picture_and_its_record_on_disk() {
    let h = start("cleanup").await;
    let id = h.submit(json!({"prompt": "x"})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["done"], 30).await;
    assert!(h.dir.join("media").join("jobs").join(&id).join("0.png").is_file());
    assert!(h.dir.join("media").join("jobs").join(&id).join("job.json").is_file());
}

#[tokio::test]
async fn a_bad_request_is_refused_with_the_reason() {
    let h = start("invalid").await;
    for (body, needle) in [
        (json!({"task": "create"}), "prompt"),
        (json!({"prompt": "x", "width": 1000}), "multiple of 16"),
        (json!({"prompt": "x", "steps": 0}), "steps"),
        (json!({"task": "paint", "prompt": "x"}), "unknown task"),
    ] {
        let resp = h.submit_as(&h.infer, body).await;
        assert_eq!(resp.status(), 400);
        assert_eq!(resp.headers()["x-cogitator-error"], "invalid_request");
        let text = resp.text().await.unwrap();
        assert!(text.contains(needle), "{text} should mention {needle}");
    }
}

#[tokio::test]
async fn a_host_without_media_says_so() {
    let h = start_with("nomedia", false, 3600).await;
    let resp = h.submit_as(&h.infer, json!({"prompt": "x"})).await;
    assert_eq!(resp.status(), 404);
    assert_eq!(resp.headers()["x-cogitator-error"], "media_unavailable");
}

#[tokio::test]
async fn the_engines_refusal_of_a_graph_is_explained_in_its_own_words() {
    let h = start("refused").await;
    // The pretend engine refuses any graph whose model is not the Klein file; asking for a model it lacks is the real-world twin.
    let id = h.submit(json!({"prompt": "x"})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["done"], 30).await;
    let comfy = cogitator::comfy::ComfyClient::local(h.comfy_port);
    let mut graph = cogitator::recipes::create_graph(&cogitator::recipes::CreateParams::from_request(&json!({"prompt": "x"})).unwrap(), "t");
    graph["unet"]["inputs"]["unet_name"] = json!("not-installed.safetensors");
    let err = comfy.submit(&graph).await.unwrap_err().to_string();
    assert!(err.contains("refused"), "{err}");
    assert!(err.contains("not-installed.safetensors"), "{err}");
}

#[tokio::test]
async fn a_job_that_fails_while_running_reports_the_engine_error() {
    let h = start("boom").await;
    let id = h.submit(json!({"prompt": "this will boom"})).await["id"].as_str().unwrap().to_string();
    let job = h.wait_for(&id, &["failed", "done"], 30).await;
    assert_eq!(job["state"], "failed");
    assert!(job["error"].as_str().unwrap().contains("CUDA out of memory"), "{job}");
    assert!(job["files"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_running_job_can_be_cancelled() {
    let h = start("cancel").await;
    let id = h.submit(json!({"prompt": "a slow one"})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["running"], 30).await;
    let resp = h.client.post(format!("{}/api/v1/media/jobs/{id}/cancel", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let job = h.wait_for(&id, &["cancelled", "done", "failed"], 10).await;
    assert_eq!(job["state"], "cancelled", "{job}");
    assert!(job["files"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_job_cancelled_before_it_starts_never_runs() {
    let h = start("cancel-queued").await;
    let first = h.submit(json!({"prompt": "a slow one"})).await["id"].as_str().unwrap().to_string();
    let second = h.submit(json!({"prompt": "never made"})).await["id"].as_str().unwrap().to_string();
    let resp = h.client.post(format!("{}/api/v1/media/jobs/{second}/cancel", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(resp.json::<Value>().await.unwrap()["state"], "cancelled");
    h.wait_for(&first, &["done"], 30).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let second = h.job(&second).await;
    assert_eq!(second["state"], "cancelled");
    assert!(second["files"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn jobs_run_one_at_a_time_in_the_order_they_arrived() {
    let h = start("order").await;
    let mut ids = Vec::new();
    for prompt in ["one", "two", "three"] {
        ids.push(h.submit(json!({"prompt": prompt})).await["id"].as_str().unwrap().to_string());
    }
    let mut finished = Vec::new();
    for id in &ids {
        finished.push(h.wait_for(id, &["done"], 30).await["updated"].as_u64().unwrap());
    }
    assert!(finished.windows(2).all(|w| w[0] <= w[1]), "finished out of order: {finished:?}");
}

#[tokio::test]
async fn a_background_job_is_held_while_a_language_model_would_have_to_go_and_runs_when_it_is_gone() {
    let h = start("held").await;
    // Load the language model: 4000 of the 7000 MB budget, so the 5000 MB engine would have to evict it.
    let resp = h
        .client
        .post(format!("{}/v1/chat/completions", h.base))
        .bearer_auth(&h.infer)
        .json(&json!({"model": "llm", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(h.manager.is_loaded("llm"));

    let resp = h.submit_as(&h.low, json!({"prompt": "background"})).await;
    assert_eq!(resp.status(), 202);
    let id = resp.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    let held = {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let job = h.client.get(format!("{}/api/v1/media/jobs/{id}", h.base)).bearer_auth(&h.low).send().await.unwrap().json::<Value>().await.unwrap();
            if job["state"] == "held" {
                break job;
            }
            assert!(Instant::now() < until, "never held: {job}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    assert!(held["held_reason"].as_str().unwrap().contains("language model"), "{held}");
    assert!(held.get("error").is_none(), "held is a wait, not an error");
    assert!(!h.manager.is_loaded(MEDIA_ENGINE_ID));

    h.manager.unload("llm").await;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let job = h.client.get(format!("{}/api/v1/media/jobs/{id}", h.base)).bearer_auth(&h.low).send().await.unwrap().json::<Value>().await.unwrap();
        if job["state"] == "done" {
            assert!(job.get("held_reason").is_none());
            break;
        }
        assert!(Instant::now() < until, "never finished after the model left: {job}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn a_normal_job_unloads_a_language_model_to_make_room() {
    let h = start("evict").await;
    h.client
        .post(format!("{}/v1/chat/completions", h.base))
        .bearer_auth(&h.infer)
        .json(&json!({"model": "llm", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    let id = h.submit(json!({"prompt": "foreground"})).await["id"].as_str().unwrap().to_string();
    let done = h.wait_for(&id, &["done", "held", "failed"], 30).await;
    assert_eq!(done["state"], "done", "{done}");
}

#[tokio::test]
async fn a_job_belongs_to_the_key_that_made_it() {
    let h = start("owner").await;
    let id = h.submit(json!({"prompt": "mine"})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["done"], 30).await;
    assert_eq!(h.job_as(&h.other, &id).await.status(), 404);
    let cancel = h.client.post(format!("{}/api/v1/media/jobs/{id}/cancel", h.base)).bearer_auth(&h.other).send().await.unwrap();
    assert_eq!(cancel.status(), 404);
    let file = h.client.get(format!("{}/api/v1/media/jobs/{id}/files/0", h.base)).bearer_auth(&h.other).send().await.unwrap();
    assert_eq!(file.status(), 404);
    let theirs: Value = h.client.get(format!("{}/api/v1/media/jobs", h.base)).bearer_auth(&h.other).send().await.unwrap().json().await.unwrap();
    assert!(theirs["jobs"].as_array().unwrap().is_empty());
    let mine: Value = h.client.get(format!("{}/api/v1/media/jobs", h.base)).bearer_auth(&h.infer).send().await.unwrap().json().await.unwrap();
    assert_eq!(mine["jobs"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn media_needs_a_key() {
    let h = start("auth").await;
    let resp = h.client.post(format!("{}/api/v1/media/jobs", h.base)).json(&json!({"prompt": "x"})).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let resp = h.client.get(format!("{}/api/v1/media/jobs", h.base)).send().await.unwrap();
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn finished_jobs_survive_a_restart_and_unfinished_ones_start_over() {
    let h = start("restart").await;
    let id = h.submit(json!({"prompt": "kept", "seed": 9})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["done"], 30).await;

    // Pretend the host stopped with a second job still waiting.
    let pending = "mj_pending00001";
    let mut record: Value = serde_json::from_slice(&std::fs::read(h.dir.join("media/jobs").join(&id).join("job.json")).unwrap()).unwrap();
    record["id"] = json!(pending);
    record["state"] = json!("running");
    record["seq"] = json!(50);
    record["files"] = json!([]);
    record["provenance"] = Value::Null;
    std::fs::create_dir_all(h.dir.join("media/jobs").join(pending)).unwrap();
    std::fs::write(h.dir.join("media/jobs").join(pending).join("job.json"), serde_json::to_vec(&record).unwrap()).unwrap();

    // A second gateway over the same data folder is the restarted host.
    let again = restart_over(&h).await;
    let kept: Value = again.client.get(format!("{}/api/v1/media/jobs/{id}", again.base)).bearer_auth(&again.infer).send().await.unwrap().json().await.unwrap();
    assert_eq!(kept["state"], "done");
    assert_eq!(kept["provenance"]["seed"], 9);
    let file = again.client.get(format!("{}/api/v1/media/jobs/{id}/files/0", again.base)).bearer_auth(&again.infer).send().await.unwrap();
    assert_eq!(file.status(), 200);

    let redone = again.wait_for(pending, &["done", "failed"], 30).await;
    assert_eq!(redone["state"], "done", "an interrupted job runs again after a restart: {redone}");
}

/// A new gateway and manager over `old`'s data folder and keys, as after a restart.
async fn restart_over(old: &Harness) -> Harness {
    let comfy_port = free_port();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: old.dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000 },
        engines: vec![fake(MEDIA_ENGINE_ID, comfy_port, 5000, "/system_stats", 600)],
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: free_port(),
        gate: None,
        media: Some(media_config(vec![old.dir.join("models")], 7 * 24 * 3600)),
    };
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager.clone(), old.dir.join("keys.json")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, infer: old.infer.clone(), other: old.other.clone(), low: old.low.clone(), client: reqwest::Client::new(), dir: old.dir.clone(), manager, comfy_port }
}

#[tokio::test]
async fn the_engine_idles_out_after_its_ttl_like_any_other() {
    let dir = std::env::temp_dir().join(format!("cog-media-idle-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let comfy_port = free_port();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000 },
        engines: vec![fake(MEDIA_ENGINE_ID, comfy_port, 5000, "/system_stats", 2)],
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: free_port(),
        gate: None,
        media: Some(media_config(Vec::new(), 3600)),
    };
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let key = store.create("forge", Scope::Infer).unwrap();
    let manager = Manager::new(&cfg);
    cogitator::manager::spawn_idle_sweeper(manager.clone());
    let state = gateway::app_state(manager.clone(), keys_path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    let client = reqwest::Client::new();
    let job: Value = client.post(format!("{base}/api/v1/media/jobs")).bearer_auth(&key).json(&json!({"prompt": "x"})).send().await.unwrap().json().await.unwrap();
    let id = job["id"].as_str().unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let j: Value = client.get(format!("{base}/api/v1/media/jobs/{id}")).bearer_auth(&key).send().await.unwrap().json().await.unwrap();
        if j["state"] == "done" {
            break;
        }
        assert!(Instant::now() < until, "{j}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(manager.is_loaded(MEDIA_ENGINE_ID));
    let until = Instant::now() + Duration::from_secs(30);
    while manager.is_loaded(MEDIA_ENGINE_ID) {
        assert!(Instant::now() < until, "the engine never idled out");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn old_results_are_deleted_after_the_keep_time() {
    // keep_results_secs of 0 makes every finished job stale at once; the sweep runs on a timer, so call it through a reopen.
    let h = start_with("sweep", true, 0).await;
    let id = h.submit(json!({"prompt": "x"})).await["id"].as_str().unwrap().to_string();
    h.wait_for(&id, &["done"], 30).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let queue = cogitator::media::MediaQueue::open(h.manager.clone()).unwrap();
    queue.sweep_now();
    assert!(queue.view("forge", &id).is_none(), "a job past its keep time is forgotten");
    assert!(!h.dir.join("media/jobs").join(&id).exists(), "and its files are deleted");
}
