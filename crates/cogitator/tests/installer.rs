use axum::Router;
use axum::extract::{Path as AxPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use cogitator::installer::{self, ModelLock, Trust};
use cogitator_core::manifest::{Artifact, EngineSpec, Manifest, Unpack, host_platform};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const NOOP: &(dyn Fn(&str, u64, Option<u64>) + Sync) = &|_, _, _| {};

struct Served {
    files: Vec<(String, Vec<u8>)>,
    ranged: AtomicUsize,
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

async fn file(State(s): State<Arc<Served>>, AxPath(path): AxPath<String>, headers: HeaderMap) -> Response {
    let Some((_, data)) = s.files.iter().find(|(n, _)| *n == path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        let start: usize = range.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap();
        s.ranged.fetch_add(1, Ordering::SeqCst);
        return (StatusCode::PARTIAL_CONTENT, data[start..].to_vec()).into_response();
    }
    data.clone().into_response()
}

async fn serve(files: Vec<(String, Vec<u8>)>, hf_lfs: bool) -> (String, Arc<Served>) {
    let state = Arc::new(Served { files, ranged: AtomicUsize::new(0) });
    let model = state.files.iter().find(|(n, _)| n == "org/repo/resolve/c0ffee/m/model.gguf").map(|(_, d)| d.clone());
    let lfs = hf_lfs;
    let app = Router::new()
        .route("/files/{*path}", get(file))
        .route("/{*path}", get(file))
        .route(
            "/api/models/org/repo/revision/main",
            get(|| async { axum::Json(json!({"sha": "c0ffee"})) }),
        )
        .route(
            "/api/models/org/repo/tree/c0ffee/m",
            get(move || {
                let model = model.clone().unwrap_or_default();
                async move {
                    let entry = if lfs {
                        json!({"path": "m/model.gguf", "size": 134, "lfs": {"oid": sha(&model), "size": model.len()}})
                    } else {
                        json!({"path": "m/model.gguf", "size": model.len()})
                    };
                    axum::Json(json!([entry]))
                }
            }),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, state)
}

fn manifest_for(base: &str, name: &str, zip: &[u8], declared: &str) -> Manifest {
    Manifest {
        engines: vec![EngineSpec {
            id: "fake".into(),
            version: "1".into(),
            binary: "fake-server".into(),
            artifacts: vec![Artifact {
                platform: host_platform(),
                variant: "cpu".into(),
                name: name.into(),
                url: format!("{base}/files/{name}"),
                sha256: declared.into(),
                size: zip.len() as u64,
                unpack: Unpack::Zip,
            }],
        }],
    }
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "fake-server.exe" } else { "fake-server" }
}

#[tokio::test]
async fn installs_a_pinned_engine_and_is_idempotent() {
    let zip = zip_of(&[(exe_name(), b"#!engine"), ("lib/helper.dll", b"dll")]);
    let (base, _) = serve(vec![("fake.zip".into(), zip.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::new();
    let manifest = manifest_for(&base, "fake.zip", &zip, &sha(&zip));

    let first = installer::install_engine(&client, &manifest, dir.path(), "fake", None, NOOP).await.unwrap();
    assert!(!first.already);
    assert_eq!(std::fs::read(&first.binary).unwrap(), b"#!engine");
    assert!(first.dir.join("lib/helper.dll").exists());

    let second = installer::install_engine(&client, &manifest, dir.path(), "fake", None, NOOP).await.unwrap();
    assert!(second.already);
}

#[tokio::test]
async fn refuses_a_download_that_does_not_match_its_pin() {
    let zip = zip_of(&[(exe_name(), b"#!engine")]);
    let (base, _) = serve(vec![("fake.zip".into(), zip.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let wrong = sha(b"something else");
    let manifest = manifest_for(&base, "fake.zip", &zip, &wrong);

    let err = installer::install_engine(&reqwest::Client::new(), &manifest, dir.path(), "fake", None, NOOP).await.unwrap_err();
    assert!(err.to_string().contains("hash mismatch"), "{err}");
    assert!(!dir.path().join("cache/fake.zip").exists(), "a bad file is not kept");
    assert!(!dir.path().join("cache/fake.zip.part").exists());
    assert!(!dir.path().join("engines").exists() || std::fs::read_dir(dir.path().join("engines/fake")).map(|mut d| d.next().is_none()).unwrap_or(true));
}

#[tokio::test]
async fn refuses_archive_entries_that_escape_the_folder() {
    let zip = zip_of(&[(exe_name(), b"ok"), ("../escape.txt", b"bad")]);
    let (base, _) = serve(vec![("evil.zip".into(), zip.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let manifest = manifest_for(&base, "evil.zip", &zip, &sha(&zip));
    let err = installer::install_engine(&reqwest::Client::new(), &manifest, dir.path(), "fake", None, NOOP).await.unwrap_err();
    assert!(err.to_string().contains("unsafe path"), "{err}");
    assert!(!dir.path().join("engines/fake/escape.txt").exists());
    assert!(!dir.path().join("engines/escape.txt").exists());
}

#[tokio::test]
async fn resumes_a_partial_download() {
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let (base, state) = serve(vec![("big.bin".into(), data.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("big.bin");
    std::fs::write(dir.path().join("big.bin.part"), &data[..40_000]).unwrap();

    let got = cogitator::fetch::download(&reqwest::Client::new(), &format!("{base}/files/big.bin"), &dest, Some(&sha(&data)), &|_, _| {})
        .await
        .unwrap();
    assert_eq!(got.size, data.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), data);
    assert_eq!(state.ranged.load(Ordering::SeqCst), 1, "the second half came from a range request");
}

#[tokio::test]
async fn pulls_from_hugging_face_at_an_exact_commit_and_locks_it() {
    let model = b"GGUF-weights".to_vec();
    let (base, _) = serve(vec![("org/repo/resolve/c0ffee/m/model.gguf".into(), model.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let rec = installer::pull_hf(&reqwest::Client::new(), dir.path(), &base, "org/repo", "m/model.gguf", None, NOOP).await.unwrap();
    assert_eq!(rec.revision.as_deref(), Some("c0ffee"));
    assert_eq!(rec.sha256, sha(&model));
    assert_eq!(rec.trust, Trust::Declared);
    assert_eq!(std::fs::read(&rec.path).unwrap(), model);
    let lock = ModelLock::load(dir.path()).unwrap();
    assert_eq!(lock.models.len(), 1);
    assert_eq!(lock.models[0].source, "hf:org/repo");
}

#[tokio::test]
async fn a_hugging_face_file_without_a_publisher_hash_is_first_download_trust() {
    let model = b"small-file".to_vec();
    let (base, _) = serve(vec![("org/repo/resolve/c0ffee/m/model.gguf".into(), model.clone())], false).await;
    let dir = tempfile::tempdir().unwrap();
    let rec = installer::pull_hf(&reqwest::Client::new(), dir.path(), &base, "org/repo", "m/model.gguf", None, NOOP).await.unwrap();
    assert_eq!(rec.trust, Trust::FirstDownload);
    assert_eq!(rec.sha256, sha(&model));
}

#[tokio::test]
async fn direct_url_enforces_a_given_hash_and_records_one_otherwise() {
    let data = b"direct".to_vec();
    let (base, _) = serve(vec![("m.gguf".into(), data.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::new();
    let url = format!("{base}/files/m.gguf");

    let bad = installer::pull_url(&client, dir.path(), &url, None, Some(&sha(b"nope")), NOOP).await;
    assert!(bad.is_err());
    let ok = installer::pull_url(&client, dir.path(), &url, None, Some(&sha(&data)), NOOP).await.unwrap();
    assert_eq!(ok.trust, Trust::Declared);
    let open = installer::pull_url(&client, dir.path(), &url, Some("copy.gguf"), None, NOOP).await.unwrap();
    assert_eq!(open.trust, Trust::FirstDownload);
    assert_eq!(open.sha256, sha(&data));
}
