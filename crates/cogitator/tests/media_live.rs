//! A real ComfyUI, for a person at the machine: `COGITATOR_LIVE_COMFYUI=<ComfyUI folder> cargo test --test media_live -- --ignored --nocapture`.
//! It starts that install through the manager like the service would, makes one Flux.2 Klein picture, and stops it.
//! `COGITATOR_LIVE_OUT=<file>` saves the picture. The models must already be in the install's model folders.

use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, LedgerConfig, MEDIA_ENGINE_ID, MediaConfig};
use cogitator_core::keys::{KeyStore, Scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[tokio::test]
#[ignore = "needs a ComfyUI install and a GPU"]
async fn a_real_comfyui_makes_a_picture_through_the_queue() {
    let Ok(comfy_dir) = std::env::var("COGITATOR_LIVE_COMFYUI") else {
        eprintln!("COGITATOR_LIVE_COMFYUI is not set; nothing to run");
        return;
    };
    let dir = std::env::temp_dir().join(format!("cog-media-live-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let media = MediaConfig {
        store_dir: None,
        samples: Default::default(),
        comfyui_dir: PathBuf::from(comfy_dir),
        python: None,
        model_paths: None,
        model_dirs: Vec::new(),
        port,
        memory_mb: 9000,
        priority: 1,
        idle_ttl_secs: 1800,
        startup_timeout_secs: 240,
        reserve_vram_gb: None,
        cache_ram_gb: None,
        ram_floor_mb: 4096,
        keep_results_secs: 3600,
        sources: Default::default(),
    };
    let mut cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("live".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 20000, floor_mb: 0, ..Default::default() },
        engines: Vec::new(),
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: 0,
        gate: None,
        media: Some(media),
        sd: None,
        access: None,
        lease: Default::default(),
        sharing: Default::default(),
    };
    cfg.add_media_engine();
    cfg.validate().unwrap();
    let keys_path = dir.join("keys.json");
    let key = KeyStore::open(&keys_path).unwrap().create("live", Scope::Infer).unwrap();
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager.clone(), keys_path).unwrap().without_share_request_notifications();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });

    let client = reqwest::Client::new();
    let began = Instant::now();
    let job: Value = client
        .post(format!("{base}/api/v1/media/jobs"))
        .bearer_auth(&key)
        .json(&json!({"prompt": "a red ceramic teapot on a wooden table, soft morning light, photograph", "seed": 7}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = job["id"].as_str().unwrap().to_string();
    let done = loop {
        let j: Value = client.get(format!("{base}/api/v1/media/jobs/{id}")).bearer_auth(&key).send().await.unwrap().json().await.unwrap();
        if j["state"] == "done" || j["state"] == "failed" {
            break j;
        }
        assert!(began.elapsed() < Duration::from_secs(600), "still {} after ten minutes", j["state"]);
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    eprintln!("finished in {:.1}s: {}", began.elapsed().as_secs_f32(), serde_json::to_string_pretty(&done).unwrap());
    assert_eq!(done["state"], "done", "{done}");
    let bytes = client.get(format!("{base}{}", done["files"][0]["url"].as_str().unwrap())).bearer_auth(&key).send().await.unwrap().bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(bytes.len() > 50_000, "a 1024 px picture is more than {} bytes", bytes.len());
    if let Ok(out) = std::env::var("COGITATOR_LIVE_OUT") {
        std::fs::write(out, &bytes).unwrap();
    }
    assert!(manager.is_loaded(MEDIA_ENGINE_ID));
    manager.unload(MEDIA_ENGINE_ID).await;
    assert!(!manager.is_loaded(MEDIA_ENGINE_ID));
}
