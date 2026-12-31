//! The management UI, the unload route, the page resolver and the pin flow, against a local stand-in for Hugging Face.
use axum::Router;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use cogitator::gateway;
use cogitator::manager::Manager;
use cogitator_core::config::{Config, LedgerConfig};
use cogitator_core::keys::{KeyStore, Scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const REV: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_Q8: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SHA_Q4: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SHA_PROJ: &str = "3333333333333333333333333333333333333333333333333333333333333333";

/// What the stand-in publishes; a test changes `q8` to play a publisher who replaced a file.
struct Upstream {
    q8: Mutex<String>,
}

async fn hf(state: Arc<Upstream>, uri: Uri) -> Response {
    let path = uri.path();
    let q8 = state.q8.lock().unwrap().clone();
    let tree = json!([
        {"type": "file", "path": "tiny-Q8_0.gguf", "size": 4_000_000_000u64, "lfs": {"oid": q8, "size": 4_000_000_000u64}},
        {"type": "file", "path": "tiny-Q4_K_M.gguf", "size": 2_000_000_000u64, "lfs": {"oid": SHA_Q4, "size": 2_000_000_000u64}},
        {"type": "file", "path": "mmproj-tiny-f16.gguf", "size": 800_000_000u64, "lfs": {"oid": SHA_PROJ, "size": 800_000_000u64}},
        {"type": "file", "path": "README.md", "size": 100}
    ]);
    let info = json!({
        "id": "acme/tiny-GGUF", "sha": REV, "gated": false, "lastModified": "2099-01-01T00:00:00.000Z",
        "library_name": "gguf", "pipeline_tag": "image-text-to-text", "tags": ["gguf", "license:apache-2.0"],
        "gguf": {"architecture": "gemma3"}, "cardData": {"license": "apache-2.0", "base_model": "acme/tiny"}
    });
    match path {
        "/api/models/acme/tiny-GGUF" => axum::Json(info).into_response(),
        p if p == format!("/api/models/acme/tiny-GGUF/revision/{REV}") => axum::Json(info).into_response(),
        p if p == format!("/api/models/acme/tiny-GGUF/tree/{REV}") => axum::Json(tree).into_response(),
        p if p == format!("/acme/tiny-GGUF/raw/{REV}/README.md") => "A small model.".into_response(),
        "/api/models" => axum::Json(json!([])).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Harness {
    base: String,
    manage: String,
    infer: String,
    dir: PathBuf,
    client: reqwest::Client,
    upstream: Arc<Upstream>,
}

async fn start(tag: &str) -> Harness {
    let upstream = Arc::new(Upstream { q8: Mutex::new(SHA_Q8.into()) });
    let up = upstream.clone();
    let app = Router::new().fallback(move |uri: Uri| hf(up.clone(), uri));
    let hf_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hf_base = format!("http://{}", hf_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(hf_listener, app).await.unwrap() });

    let dir = std::env::temp_dir().join(format!("cog-ui-{}-{}", tag, std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        name: Some("test".into()),
        peers: Vec::new(),
        data_dir: dir.clone(),
        ledger: LedgerConfig { total_mb: 8000, floor_mb: 1000, ..Default::default() },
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
    let infer = store.create("t-infer", Scope::Infer).unwrap();
    let manage = store.create("t-manage", Scope::Manage).unwrap();
    let manager = Manager::new(&cfg);
    let state = gateway::app_state(manager, keys_path).unwrap().without_share_request_notifications().with_hf_endpoint(&hf_base);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway::router(state)).await.unwrap() });
    Harness { base, manage, infer, dir, client: reqwest::Client::builder().no_proxy().build().unwrap(), upstream }
}

impl Harness {
    async fn post(&self, key: &str, path: &str, body: Value) -> (u16, Value) {
        let r = self.client.post(format!("{}{path}", self.base)).bearer_auth(key).json(&body).send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn pin_body(q8_hash: &str) -> Value {
    json!({
        "repo": "acme/tiny-GGUF", "revision": REV, "id": "tiny-q8", "kind": "text", "title": "Tiny",
        "files": [{"path": "tiny-Q8_0.gguf", "sha256": q8_hash}, {"path": "mmproj-tiny-f16.gguf", "sha256": SHA_PROJ}],
        "memory_mb": 5200
    })
}

#[tokio::test]
async fn the_app_pieces_are_installable_and_cacheable() {
    let h = start("pwa").await;
    let get = |path: &str| h.client.get(format!("{}{path}", h.base)).send();
    let manifest = get("/ui/manifest.webmanifest").await.unwrap();
    assert_eq!(manifest.status(), 200);
    let doc: Value = manifest.json().await.unwrap();
    assert_eq!(doc["name"], "Cogitator");
    assert_eq!(doc["scope"], "/");
    assert_eq!(doc["start_url"], "/");
    assert!(doc["icons"].as_array().unwrap().iter().any(|i| i["purpose"] == "maskable"));
    for path in ["/ui/icon-192.png", "/ui/icon-512.png", "/ui/icon-maskable-512.png", "/ui/apple-touch-icon.png"] {
        let r = get(path).await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        assert_eq!(r.headers()["content-type"], "image/png", "{path}");
        assert_eq!(&r.bytes().await.unwrap()[1..4], b"PNG", "{path}");
    }
    let ico = get("/favicon.ico").await.unwrap();
    assert_eq!(ico.headers()["content-type"], "image/x-icon");
    let svg = get("/ui/icon.svg?form=tray&ledger=0.5&dot=red").await.unwrap().text().await.unwrap();
    assert!(svg.starts_with("<svg") && svg.contains("#ff6b5e"));
    let font = get("/ui/fonts/ibm-plex-sans.woff2").await.unwrap();
    assert_eq!(font.headers()["content-type"], "font/woff2");
    assert_eq!(&font.bytes().await.unwrap()[..4], b"wOF2");
    assert!(get("/ui/fonts/fonts.css").await.unwrap().text().await.unwrap().contains("Marcellus SC"));
    let sw = get("/ui/sw.js").await.unwrap();
    assert_eq!(sw.headers()["service-worker-allowed"], "/");
    let body = sw.text().await.unwrap();
    assert!(!body.contains("__BUILD__"), "the build stamp is filled in");
    let stamp = body.split("const BUILD = '").nth(1).and_then(|rest| rest.split('\'').next()).unwrap_or_default();
    assert!(stamp.len() == 12 && stamp.chars().all(|c| c.is_ascii_hexdigit()), "the worker carries a content hash so a new build replaces the cached shell: {stamp}");
    let first = get("/ui/cabinet.js").await.unwrap();
    let etag = first.headers()["etag"].to_str().unwrap().to_string();
    let again = h.client.get(format!("{}/ui/cabinet.js", h.base)).header("if-none-match", &etag).send().await.unwrap();
    assert_eq!(again.status(), 304, "an unchanged file revalidates for free");
    let packed = h.client.get(format!("{}/ui/cabinet.js", h.base)).header("accept-encoding", "gzip").send().await.unwrap();
    assert_eq!(packed.headers()["content-encoding"], "gzip");
}

#[tokio::test]
async fn the_stream_pushes_a_snapshot_and_wants_a_manage_key() {
    let h = start("stream").await;
    let url = format!("{}/api/v1/stream", h.base);
    assert_eq!(h.client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(h.client.get(&url).bearer_auth(&h.infer).send().await.unwrap().status(), 403);
    let mut resp = h.client.get(&url).bearer_auth(&h.manage).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    // The snapshot is larger than one network chunk, so read until the frame's blank-line terminator.
    let mut frame = Vec::new();
    while !frame.ends_with(b"

") {
        frame.extend_from_slice(&resp.chunk().await.unwrap().expect("a first frame"));
    }
    let text = String::from_utf8(frame).unwrap();
    let doc: Value = serde_json::from_str(text.strip_prefix("data: ").unwrap().trim()).unwrap();
    assert!(doc["hosts"]["self"]["name"].is_string());
    assert!(doc["installs"]["requests"].is_array());
    assert!(doc["catalog"]["models"].is_array());
}

#[tokio::test]
async fn the_ui_is_served_without_a_key_and_the_api_is_not() {
    let h = start("ui").await;
    let page = h.client.get(format!("{}/", h.base)).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
    let html = page.text().await.unwrap();
    assert!(html.contains("<cab-app"));
    // The home-screen icons ride inside the page, since a phone fetches linked ones without the sign-in cookie.
    assert!(html.contains(r#"rel="apple-touch-icon" href="data:image/jpeg;base64,"#), "touch icon is not inline");
    assert!(!html.contains("__TOUCH_ICON__") && !html.contains("__FAVICON__"));
    assert!(html.contains(r#"rel="manifest" href="/ui/manifest.webmanifest" crossorigin="use-credentials""#));
    for (path, mime) in [("cabinet.css", "text/css"), ("cabinet.js", "text/javascript"), ("views.js", "text/javascript")] {
        let r = h.client.get(format!("{}/ui/{path}", h.base)).send().await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with(mime), "{path}");
    }
    assert_eq!(h.client.get(format!("{}/ui/secrets.toml", h.base)).send().await.unwrap().status(), 404);
    assert_eq!(h.client.get(format!("{}/ui/..%2Fcogitator.toml", h.base)).send().await.unwrap().status(), 404);
    let hosts = h.client.get(format!("{}/api/v1/hosts", h.base)).send().await.unwrap();
    assert_eq!(hosts.status(), 401, "the page holds no data; the API still wants a key");
}

#[tokio::test]
async fn resolving_needs_a_manage_key_and_changes_nothing() {
    let h = start("resolve").await;
    let (status, _) = h.post(&h.infer, "/api/v1/resolve", json!({"url": "acme/tiny-GGUF"})).await;
    assert_eq!(status, 403, "an inference key cannot read pages on the owner's behalf");

    let (status, body) = h.post(&h.manage, "/api/v1/resolve", json!({"url": "https://huggingface.co/acme/tiny-GGUF"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repo"], "acme/tiny-GGUF");
    assert_eq!(body["revision"], REV);
    assert_eq!(body["kind"], "text");
    assert_eq!(body["servable"], true);
    assert_eq!(body["recency"]["verdict"], "fresh");
    let variants = body["variants"].as_array().unwrap();
    assert_eq!(variants.len(), 2);
    assert_eq!(body["mmproj"]["path"], "mmproj-tiny-f16.gguf");
    let me = &body["hosts"].as_array().unwrap()[0];
    assert_eq!(me["host"], "cogitator");
    assert_eq!(me["pick"]["path"], "tiny-Q8_0.gguf", "the best variant that fits 7 GB free is chosen: {me}");
    assert!(!h.dir.join("catalog.local.toml").exists(), "resolving never writes the catalog");

    let (status, body) = h.post(&h.manage, "/api/v1/resolve", json!({"url": "acme/missing"})).await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], "page_not_found");
    let (status, _) = h.post(&h.manage, "/api/v1/resolve", json!({"url": "not a page"})).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn a_pin_captures_what_was_reviewed_and_shows_up_in_the_catalog() {
    let h = start("pin").await;
    let (status, body) = h.post(&h.manage, "/api/v1/pin", pin_body(SHA_Q8)).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["id"], "tiny-q8");

    let toml = std::fs::read_to_string(h.dir.join("catalog.local.toml")).unwrap();
    assert!(toml.contains("tiny-q8") && toml.contains(SHA_Q8) && toml.contains(REV), "{toml}");
    assert!(toml.contains("origin"), "an owner-added entry says so");

    let r = h.client.get(format!("{}/v1/cogitator/catalog", h.base)).bearer_auth(&h.infer).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let cat: Value = r.json().await.unwrap();
    let entry = cat["models"].as_array().unwrap().iter().find(|m| m["id"] == "tiny-q8").expect("pinned entry listed");
    assert_eq!(entry["installed"], false);
    assert_eq!(entry["license"], "apache-2.0");
    assert!(entry["origin"].is_string());

    let (status, body) = h.post(&h.manage, "/api/v1/pin", pin_body(SHA_Q8)).await;
    assert_eq!(status, 422, "a second pin of the same id is refused: {body}");
}

#[tokio::test]
async fn a_pin_is_refused_when_the_publisher_changed_a_file_after_review() {
    let h = start("changed").await;
    *h.upstream.q8.lock().unwrap() = "9".repeat(64);
    let (status, body) = h.post(&h.manage, "/api/v1/pin", pin_body(SHA_Q8)).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "page_changed");
    assert!(!h.dir.join("catalog.local.toml").exists(), "nothing was saved");
}

#[tokio::test]
async fn a_pin_with_a_bad_id_or_commit_is_refused_before_anything_is_fetched() {
    let h = start("bad").await;
    let mut body = pin_body(SHA_Q8);
    body["id"] = json!("Has Spaces");
    assert_eq!(h.post(&h.manage, "/api/v1/pin", body).await.0, 400);
    let mut body = pin_body(SHA_Q8);
    body["revision"] = json!("main");
    assert_eq!(h.post(&h.manage, "/api/v1/pin", body).await.0, 400);
    let mut body = pin_body(SHA_Q8);
    body["kind"] = json!("image");
    assert_eq!(h.post(&h.manage, "/api/v1/pin", body).await.0, 400);
}

#[tokio::test]
async fn unloading_a_model_that_is_not_loaded_says_so() {
    let h = start("unload").await;
    let (status, body) = h.post(&h.manage, "/api/v1/unload", json!({"model": "nothing"})).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "not_loaded");
    assert_eq!(h.post(&h.manage, "/api/v1/unload", json!({})).await.0, 400);
    assert_eq!(h.post(&h.infer, "/api/v1/unload", json!({"model": "nothing"})).await.0, 403);
}
