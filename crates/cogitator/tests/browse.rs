//! The model browser's routes against a local stand-in for Hugging Face: live search with filters and paging, and the
//! per-model page with a real GGUF header read through a range request.
use axum::Router;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use cogitator::gateway;
use cogitator::gguf::build_header;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, LedgerConfig};
use cogitator_core::keys::{KeyStore, Scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const REV: &str = "0123456789abcdef0123456789abcdef01234567";

fn sha(c: char) -> String {
    c.to_string().repeat(64)
}

fn u32v(n: u32) -> Vec<u8> {
    n.to_le_bytes().to_vec()
}

/// A Llama-shaped header: 32 layers, 8 key-value heads of 128, 8,192 tokens of context.
fn header() -> Vec<u8> {
    build_header(
        "llama",
        &[("block_count", 4, u32v(32)), ("context_length", 4, u32v(8192)), ("embedding_length", 4, u32v(4096)), ("attention.head_count", 4, u32v(32)), ("attention.head_count_kv", 4, u32v(8))],
    )
}

fn items() -> Vec<Value> {
    let gguf = |id: &str| json!({"id": id, "tags": ["gguf", "text-generation"], "pipeline_tag": "text-generation", "downloads": 5000, "likes": 40, "lastModified": "2099-01-01T00:00:00.000Z", "gated": false});
    vec![
        gguf("acme/Tiny-8B-GGUF"),
        json!({"id": "mlx-community/Tiny-8B-4bit", "tags": ["mlx", "safetensors", "text-generation"], "pipeline_tag": "text-generation", "downloads": 900, "likes": 5, "lastModified": "2099-01-01T00:00:00.000Z", "gated": false}),
        gguf("acme/Huge-400B-GGUF"),
    ]
}

struct Upstream {
    ranges: Mutex<Vec<String>>,
    lists: Mutex<Vec<String>>,
}

async fn hf(state: Arc<Upstream>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path();
    let query = uri.query().unwrap_or("");
    let tree = json!([
        {"type": "file", "path": "Tiny-8B-F16.gguf", "size": 16_000_000_000u64, "lfs": {"oid": sha('a'), "size": 16_000_000_000u64}},
        {"type": "file", "path": "Tiny-8B-Q8_0.gguf", "size": 8_500_000_000u64, "lfs": {"oid": sha('b'), "size": 8_500_000_000u64}},
        {"type": "file", "path": "Tiny-8B-Q6_K.gguf", "size": 6_600_000_000u64, "lfs": {"oid": sha('c'), "size": 6_600_000_000u64}},
        {"type": "file", "path": "Tiny-8B-Q4_K_M.gguf", "size": 4_900_000_000u64, "lfs": {"oid": sha('d'), "size": 4_900_000_000u64}},
        {"type": "file", "path": "README.md", "size": 100}
    ]);
    let info = |id: &str, tags: Value| json!({"id": id, "sha": REV, "gated": false, "lastModified": "2099-01-01T00:00:00.000Z", "pipeline_tag": "text-generation", "tags": tags, "cardData": {"license": "apache-2.0"}});
    match path {
        "/api/models" => {
            state.lists.lock().unwrap().push(query.to_string());
            let all = items();
            let second = query.contains("cursor=P2");
            let builds = query.contains("base_model");
            let body: Vec<Value> = if second {
                vec![all[2].clone()]
            } else if builds {
                vec![all[0].clone()]
            } else {
                vec![all[0].clone(), all[1].clone()]
            };
            let mut resp = axum::Json(body).into_response();
            if !second && !builds && !query.contains("author=") {
                resp.headers_mut().insert(header::LINK, "<http://hf.test/api/models?cursor=P2&limit=3>; rel=\"next\"".parse().unwrap());
            }
            resp
        }
        "/api/models/acme/Tiny-8B-GGUF" => axum::Json(info("acme/Tiny-8B-GGUF", json!(["gguf", "text-generation"]))).into_response(),
        "/api/models/mlx-community/Tiny-8B-4bit" => axum::Json(info("mlx-community/Tiny-8B-4bit", json!(["mlx", "safetensors", "base_model:acme/Tiny-8B"]))).into_response(),
        p if p == format!("/api/models/acme/Tiny-8B-GGUF/tree/{REV}") => axum::Json(tree).into_response(),
        p if p == format!("/api/models/mlx-community/Tiny-8B-4bit/tree/{REV}") => axum::Json(json!([{"type": "file", "path": "model.safetensors", "size": 4_000_000_000u64}])).into_response(),
        p if p.contains("/raw/") => "A small model for testing the browser.".into_response(),
        p if p == format!("/acme/Tiny-8B-GGUF/resolve/{REV}/Tiny-8B-Q4_K_M.gguf") => {
            let range = headers.get(header::RANGE).and_then(|r| r.to_str().ok()).unwrap_or("").to_string();
            state.ranges.lock().unwrap().push(range);
            let mut body = header();
            body.resize(body.len() + 4096, 0);
            (StatusCode::PARTIAL_CONTENT, body).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Harness {
    base: String,
    manage: String,
    dir: PathBuf,
    client: reqwest::Client,
    upstream: Arc<Upstream>,
}

async fn start(tag: &str) -> Harness {
    let upstream = Arc::new(Upstream { ranges: Mutex::default(), lists: Mutex::default() });
    let up = upstream.clone();
    let app = Router::new().fallback(move |uri: Uri, h: HeaderMap| hf(up.clone(), uri, h));
    let hf_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hf_base = format!("http://{}", hf_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(hf_listener, app).await.unwrap() });

    let dir = std::env::temp_dir().join(format!("cog-browse-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 16_000, floor_mb: 1000, ..Default::default() },
        engines: Vec::new(),
        roles: Vec::new(),
        register: Default::default(),
        register_port_base: 0,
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
    let manage = store.create("t-manage", Scope::Manage).unwrap();
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager, keys_path).unwrap().without_share_request_notifications().with_hf_endpoint(&hf_base);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, manage, dir, client: reqwest::Client::builder().no_proxy().build().unwrap(), upstream }
}

impl Harness {
    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self.client.get(format!("{}{path}", self.base)).bearer_auth(&self.manage).send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn names(page: &Value) -> Vec<String> {
    page["items"].as_array().unwrap().iter().map(|i| i["repo"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn search_hides_what_this_fleet_cannot_run_and_pages_on() {
    let h = start("search").await;
    let apple = cogitator::platform::detect().is_apple_silicon();
    let (status, page) = h.get("/api/v1/browse/search?q=tiny").await;
    assert_eq!(status, 200, "{page}");
    // The default is GGUF only and hides what the fleet cannot run.
    assert_eq!(names(&page), vec!["acme/Tiny-8B-GGUF", "acme/Huge-400B-GGUF"], "paging pulled the second page too, and the MLX build is hidden: {page}");
    assert_eq!(page["hosts"].as_array().unwrap().len(), 1);
    assert_eq!(page["host"], "cogitator");
    let first = &page["items"][0];
    assert_eq!(first["compat"]["installable"], true);
    assert_eq!(first["params_b"], 8.0);
    assert_eq!(first["fit"]["tier"], "gpu", "an 8B model fits a 15 GB budget: {first}");
    assert_eq!(page["items"][1]["fit"]["tier"], "no", "400B fits nowhere");

    let (_, all) = h.get("/api/v1/browse/search?q=tiny&format=all&compat=all").await;
    let mlx = all["items"].as_array().unwrap().iter().find(|i| i["repo"] == "mlx-community/Tiny-8B-4bit").expect("shown when asked for everything");
    assert_eq!(mlx["compat"]["level"], if apple { "hardware" } else { "incompatible" });

    let (_, mlx_only) = h.get("/api/v1/browse/search?q=tiny&format=mlx").await;
    assert_eq!(mlx_only["hidden"].as_u64().unwrap() >= 1, !apple, "the MLX build is counted as hidden on a PC: {mlx_only}");

    let (_, small) = h.get("/api/v1/browse/search?q=tiny&fit=gpu").await;
    assert_eq!(names(&small), vec!["acme/Tiny-8B-GGUF"]);
    assert!(small["hidden"].as_u64().unwrap() >= 1);

    let (_, direct) = h.get("/api/v1/browse/search?q=https%3A%2F%2Fhuggingface.co%2Facme%2FTiny-8B-GGUF").await;
    assert_eq!(direct["direct"], "acme/Tiny-8B-GGUF");
    assert!(direct["items"].as_array().unwrap().is_empty());
    let lists = h.upstream.lists.lock().unwrap().clone();
    assert!(lists.iter().any(|q| q.contains("filter=gguf") && q.contains("search=tiny") && q.contains("sort=trendingScore")), "{lists:?}");
    assert!(lists.iter().all(|q| !q.contains("huggingface.co")), "a pasted address is not sent as a search");
}

#[tokio::test]
async fn the_model_page_ranks_quants_from_the_real_header() {
    let h = start("detail").await;
    let (status, d) = h.get("/api/v1/browse/model?repo=acme/Tiny-8B-GGUF&ctx=8192").await;
    assert_eq!(status, 200, "{d}");
    assert_eq!(d["exact"], true, "the header was read");
    assert_eq!(d["dims"]["layers"], 32);
    assert_eq!(d["compat"]["installable"], true);
    let ranges = h.upstream.ranges.lock().unwrap().clone();
    assert_eq!(ranges, vec!["bytes=0-2097151".to_string()], "only the start of one file was asked for");

    let v = |q: &str| d["analysis"].as_array().unwrap().iter().find(|v| v["quant"] == q).unwrap().clone();
    // The budget is 15,000 MB: Q8_0 is 8,500 + 1,024 of cache + 450 of buffers; F16 is 16,000 + the same.
    assert_eq!(v("Q8_0")["need_mb"], 8_500 + 1_024 + 450);
    assert_eq!(v("Q8_0")["tier"], "gpu");
    assert_eq!(v("F16")["tier"], "split");
    assert!(v("F16")["gpu_pct"].as_u64().unwrap() > 0 && v("F16")["gpu_layers"].as_u64().unwrap() < 32);
    assert_eq!(v("Q8_0")["best_gpu"], true);
    assert_eq!(v("Q6_K")["recommended"], true, "Q6_K is the balanced pick below the Q8_0 ceiling");
    assert_eq!(v("F16")["best_split"], true);
    assert!(d["recommendation"]["reason"].as_str().unwrap().contains("Q6_K is the best balance"), "{}", d["recommendation"]["reason"]);
    assert_eq!(d["machines"][0]["host"], "cogitator");
    assert_eq!(d["machines"][0]["recommended"], "Q6_K");

    // A longer context costs more cache and no further file reads: the header is cached.
    let (_, long) = h.get("/api/v1/browse/model?repo=acme/Tiny-8B-GGUF&ctx=32768").await;
    let need = long["analysis"].as_array().unwrap().iter().find(|v| v["quant"] == "Q8_0").unwrap()["need_mb"].as_u64().unwrap();
    assert_eq!(need, 8_500 + 4_096 + 450);
    assert_eq!(h.upstream.ranges.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_repository_cogitator_cannot_serve_points_at_gguf_builds() {
    let h = start("builds").await;
    let (status, d) = h.get("/api/v1/browse/model?repo=mlx-community/Tiny-8B-4bit").await;
    assert_eq!(status, 200, "{d}");
    assert_eq!(d["servable"], false);
    assert!(d["analysis"].as_array().unwrap().is_empty());
    assert_eq!(d["builds"][0]["repo"], "acme/Tiny-8B-GGUF");
    assert_eq!(d["builds"][0]["compat"]["installable"], true);
    let lists = h.upstream.lists.lock().unwrap().clone();
    assert!(lists.iter().any(|q| q.contains("base_model") && q.contains("acme%2FTiny-8B")), "the builds query names the base model: {lists:?}");
    let (missing, _) = h.get("/api/v1/browse/model?repo=nobody/nothing").await;
    assert_eq!(missing, 404);
    let (bad, _) = h.get("/api/v1/browse/model").await;
    assert_eq!(bad, 400);
}
