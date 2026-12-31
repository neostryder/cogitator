//! Media jobs on stable-diffusion.cpp models: the config that names them, the engine the manager starts for each, the job that
//! picks one, and the result and provenance that come back. The fake engine answers `sd-server`'s API on its own port.

use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, EngineConfig, LedgerConfig, MEDIA_ENGINE_ID, MediaConfig, SdConfig, SdKind, SdModel};
use cogitator_core::keys::{KeyStore, Scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Harness {
    base: String,
    key: String,
    client: reqwest::Client,
    dir: PathBuf,
    manager: Arc<Manager>,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The fake engine in place of a real server: same id, port, health path and memory as the config gave the engine, but started the
/// way the fake understands.
fn as_fake(engine: EngineConfig) -> EngineConfig {
    EngineConfig {
        command: env!("CARGO_BIN_EXE_fake_engine").into(),
        args: vec!["--port".into(), "${PORT}".into(), "--name".into(), engine.id.clone(), "--startup-delay-ms".into(), "100".into()],
        startup_timeout_secs: 20,
        cwd: None,
        ..engine
    }
}

fn sd_model(name: &str, kind: SdKind, file: &std::path::Path) -> SdModel {
    SdModel {
        name: name.into(),
        kind,
        args: vec!["--diffusion-model".into(), file.to_string_lossy().into_owned(), "--cfg-scale".into(), "3.0".into()],
        memory_mb: 3000,
        port: None,
        priority: 1,
        idle_ttl_secs: 600,
        startup_timeout_secs: 20,
        gated: false,
        steps: (kind == SdKind::Image).then_some(8),
        cfg: Some(3.0),
        sampler: None,
        sigmas: None,
        scheduler: None,
        edit: false,
        frames: None,
        fps: None,
    }
}

fn media_config() -> MediaConfig {
    MediaConfig {
        store_dir: None,
        samples: Default::default(),
        comfyui_dir: PathBuf::from("unused"),
        python: None,
        model_paths: None,
        model_dirs: Vec::new(),
        port: 0,
        memory_mb: 3000,
        priority: 1,
        idle_ttl_secs: 600,
        startup_timeout_secs: 20,
        reserve_vram_gb: None,
        cache_ram_gb: None,
        ram_floor_mb: 0,
        keep_results_secs: 3600,
        sources: Default::default(),
    }
}

async fn start(tag: &str, with_comfy: bool, models: &[(&str, SdKind)]) -> Harness {
    let dir = std::env::temp_dir().join(format!("cog-sd-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let weights = dir.join("pup.gguf");
    std::fs::write(&weights, b"abc").unwrap();
    let sd = SdConfig {
        command: PathBuf::from("sd-server"),
        port_base: free_port(),
        keep_results_secs: 3600,
        models: models.iter().map(|(name, kind)| sd_model(name, *kind, &weights)).collect(),
    };
    let ports: Vec<u16> = (0..models.len()).map(|_| free_port()).collect();
    let mut sd = sd;
    for (model, port) in sd.models.iter_mut().zip(&ports) {
        model.port = Some(*port);
    }
    let mut engines: Vec<EngineConfig> = sd.engines().into_iter().map(as_fake).collect();
    let mut media = None;
    if with_comfy {
        let mut comfy = media_config().engine(&dir, cogitator_core::config::MediaMode::Full);
        comfy.port = free_port();
        comfy.args = vec!["--port".into(), "${PORT}".into(), "--name".into(), MEDIA_ENGINE_ID.into(), "--startup-delay-ms".into(), "100".into()];
        comfy.command = env!("CARGO_BIN_EXE_fake_engine").into();
        comfy.cwd = None;
        comfy.env.clear();
        engines.push(comfy);
        media = Some(media_config());
        std::fs::create_dir_all(dir.join("models")).unwrap();
    }
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000, preempt_drain_secs: 1, cap_percent: None, warm: Vec::new() },
        engines,
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: free_port(),
        gate: None,
        media,
        sd: (!models.is_empty()).then_some(sd),
        access: None,
        lease: Default::default(),
        sharing: Default::default(),
    };
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let mut store = KeyStore::open(&keys_path).unwrap();
    let key = store.create("forge", Scope::Infer).unwrap();
    let manager = Manager::new(&cfg);
    cogitator::manager::spawn_idle_sweeper(manager.clone());
    let state = gateway::app_state(manager.clone(), keys_path).unwrap().without_share_request_notifications();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, key, client: reqwest::Client::new(), dir, manager }
}

impl Harness {
    async fn submit_raw(&self, body: Value) -> reqwest::Response {
        self.client.post(format!("{}/api/v1/media/jobs", self.base)).bearer_auth(&self.key).json(&body).send().await.unwrap()
    }

    async fn submit(&self, body: Value) -> String {
        let resp = self.submit_raw(body).await;
        assert_eq!(resp.status(), 202, "a valid job is accepted");
        resp.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    }

    async fn job(&self, id: &str) -> Value {
        self.client.get(format!("{}/api/v1/media/jobs/{id}", self.base)).bearer_auth(&self.key).send().await.unwrap().json().await.unwrap()
    }

    async fn wait_for(&self, id: &str, states: &[&str]) -> Value {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let job = self.job(id).await;
            if states.contains(&job["state"].as_str().unwrap()) {
                return job;
            }
            assert!(Instant::now() < until, "job {id} never reached {states:?}; last seen {job}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// What the newest job sent to the pretend server named `engine`.
    async fn last_sent(&self, engine: &str) -> Value {
        let port = self.manager.engine_config(engine).unwrap().port;
        self.client.get(format!("http://127.0.0.1:{port}/sdcpp/v1/last")).send().await.unwrap().json().await.unwrap()
    }
}

#[tokio::test]
async fn a_host_with_only_sd_models_makes_a_picture_with_the_models_own_settings() {
    let h = start("image", false, &[("pup", SdKind::Image)]).await;
    let id = h.submit(json!({"prompt": "a fox", "seed": 42, "width": 512, "height": 768})).await;
    let done = h.wait_for(&id, &["done", "failed"]).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["files"][0]["content_type"], "image/png");
    let bytes = h.client.get(format!("{}{}", h.base, done["files"][0]["url"].as_str().unwrap())).bearer_auth(&h.key).send().await.unwrap().bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "the result is the engine's picture, byte for byte");

    let sent = h.last_sent("sd-pup").await;
    assert_eq!(sent["kind"], "img_gen");
    assert_eq!(sent["body"]["sample_params"]["sample_steps"], 8, "a job that names no steps takes the model's");
    assert_eq!(sent["body"]["sample_params"]["guidance"]["txt_cfg"], 3.0);
    assert_eq!((sent["body"]["width"].as_u64(), sent["body"]["height"].as_u64(), sent["body"]["seed"].as_u64()), (Some(512), Some(768), Some(42)));

    let p = &done["provenance"];
    assert_eq!(p["recipe"], "sd-pup");
    assert_eq!(p["engine"]["name"], "stable-diffusion.cpp");
    assert_eq!(p["seed"], 42);
    assert_eq!(p["parameters"]["model"], "pup");
    assert_eq!(p["parameters"]["steps"], 8);
    let models = p["models"].as_array().unwrap();
    assert_eq!((models[0]["role"].as_str(), models[0]["file"].as_str(), models[0]["size"].as_u64()), (Some("diffusion-model"), Some("pup.gguf"), Some(3)));
    h.manager.shutdown().await;
}

#[tokio::test]
async fn a_job_that_sets_its_own_steps_keeps_them() {
    let h = start("steps", false, &[("pup", SdKind::Image)]).await;
    let id = h.submit(json!({"prompt": "a fox", "steps": 20})).await;
    h.wait_for(&id, &["done"]).await;
    assert_eq!(h.last_sent("sd-pup").await["body"]["sample_params"]["sample_steps"], 20);
    h.manager.shutdown().await;
}

#[tokio::test]
async fn a_video_model_takes_its_size_and_clip_length_and_returns_a_clip() {
    let h = start("video", false, &[("pup", SdKind::Image), ("reel", SdKind::Video)]).await;
    let id = h.submit(json!({"prompt": "rain on a window", "model": "reel"})).await;
    let done = h.wait_for(&id, &["done", "failed"]).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["files"][0]["content_type"], "video/webm");
    assert_eq!(done["files"][0]["name"], "0.webm");
    let sent = h.last_sent("sd-reel").await;
    assert_eq!(sent["kind"], "vid_gen");
    assert_eq!((sent["body"]["width"].as_u64(), sent["body"]["height"].as_u64()), (Some(832), Some(480)));
    assert_eq!((sent["body"]["video_frames"].as_u64(), sent["body"]["fps"].as_u64()), (Some(33), Some(16)));
    assert_eq!(sent["body"]["sample_params"]["sample_steps"], 30);

    let longer = h.submit(json!({"prompt": "rain", "model": "reel", "frames": 17, "fps": 8, "width": 640, "height": 368})).await;
    h.wait_for(&longer, &["done"]).await;
    let sent = h.last_sent("sd-reel").await;
    assert_eq!((sent["body"]["video_frames"].as_u64(), sent["body"]["fps"].as_u64(), sent["body"]["width"].as_u64()), (Some(17), Some(8), Some(640)));
    h.manager.shutdown().await;
}

#[tokio::test]
async fn a_job_that_names_no_model_goes_to_the_first_image_model() {
    let h = start("default", false, &[("reel", SdKind::Video), ("pup", SdKind::Image)]).await;
    let id = h.submit(json!({"prompt": "a fox"})).await;
    let done = h.wait_for(&id, &["done"]).await;
    assert_eq!(done["provenance"]["recipe"], "sd-pup", "a video model is never the default for a picture");
    h.manager.shutdown().await;
}

#[tokio::test]
async fn an_unknown_model_is_refused_with_the_names_the_host_has() {
    let h = start("unknown", false, &[("pup", SdKind::Image), ("reel", SdKind::Video)]).await;
    let resp = h.submit_raw(json!({"prompt": "a fox", "model": "dragon"})).await;
    assert_eq!(resp.status(), 400);
    let text = resp.text().await.unwrap();
    assert!(text.contains("unknown model") && text.contains("pup") && text.contains("reel"), "{text}");
    let resp = h.submit_raw(json!({"prompt": "a fox", "model": "comfyui"})).await;
    assert_eq!(resp.status(), 400, "there is no ComfyUI here");
    h.manager.shutdown().await;
}

#[tokio::test]
async fn a_failed_job_says_what_the_engine_said() {
    let h = start("boom", false, &[("pup", SdKind::Image)]).await;
    let id = h.submit(json!({"prompt": "boom"})).await;
    let failed = h.wait_for(&id, &["failed", "done"]).await;
    assert_eq!(failed["state"], "failed");
    assert!(failed["error"].as_str().unwrap().contains("out of memory"), "{failed}");
    h.manager.shutdown().await;
}

#[tokio::test]
async fn a_running_job_can_be_cancelled() {
    let h = start("cancel", false, &[("pup", SdKind::Image)]).await;
    let id = h.submit(json!({"prompt": "a slow one"})).await;
    h.wait_for(&id, &["running"]).await;
    h.client.post(format!("{}/api/v1/media/jobs/{id}/cancel", h.base)).bearer_auth(&h.key).send().await.unwrap();
    let ended = h.wait_for(&id, &["cancelled", "done", "failed"]).await;
    assert_eq!(ended["state"], "cancelled", "{ended}");
    h.manager.shutdown().await;
}

#[tokio::test]
async fn a_host_with_both_engines_prefers_sd_and_still_runs_comfyui_by_name() {
    let h = start("both", true, &[("pup", SdKind::Image)]).await;
    let plain = h.submit(json!({"prompt": "a fox"})).await;
    assert_eq!(h.wait_for(&plain, &["done"]).await["provenance"]["recipe"], "sd-pup");
    std::fs::create_dir_all(h.dir.join("models")).unwrap();
    let comfy = h.submit(json!({"prompt": "a fox", "model": "comfyui"})).await;
    let done = h.wait_for(&comfy, &["done", "failed"]).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["provenance"]["recipe"], "flux2-klein-create");
    assert_eq!(done["provenance"]["engine"]["name"], "comfyui");
    h.manager.shutdown().await;
}
