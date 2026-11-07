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
                only: Vec::new(),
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

const REV: &str = "0123456789abcdef0123456789abcdef01234567";

fn entry_for(data: &[u8], declared: &str) -> cogitator_core::catalog::CatalogModel {
    use cogitator_core::catalog::{CatalogFile, CatalogModel};
    CatalogModel {
        id: "demo".into(),
        title: "Demo".into(),
        kind: "text".into(),
        source: "hf:org/repo".into(),
        revision: REV.into(),
        license: "apache-2.0".into(),
        base: "org/base".into(),
        provenance: "test".into(),
        memory_mb: 100,
        origin: None,
        dimension: None,
        query_prefix: String::new(),
        document_prefix: String::new(),
        files: vec![CatalogFile { path: "m/model.gguf".into(), sha256: declared.into(), size: data.len() as u64, role: "model".into() }],
    }
}

#[tokio::test]
async fn pulls_a_catalog_model_and_records_it_as_pinned() {
    let data = b"catalog-weights".to_vec();
    let (base, _) = serve(vec![(format!("org/repo/resolve/{REV}/m/model.gguf"), data.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let entry = entry_for(&data, &sha(&data));
    let recs = installer::pull_catalog(&reqwest::Client::new(), dir.path(), &base, &entry, NOOP).await.unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].trust, Trust::Pinned);
    assert_eq!(recs[0].catalog.as_deref(), Some("demo"));
    assert_eq!(std::fs::read(&recs[0].path).unwrap(), data);
    assert_eq!(ModelLock::load(dir.path()).unwrap().models.len(), 1);
}

#[tokio::test]
async fn refuses_a_catalog_file_that_does_not_match_its_pin() {
    let data = b"catalog-weights".to_vec();
    let (base, _) = serve(vec![(format!("org/repo/resolve/{REV}/m/model.gguf"), data.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let entry = entry_for(&data, &sha(b"something else"));
    let err = installer::pull_catalog(&reqwest::Client::new(), dir.path(), &base, &entry, NOOP).await.unwrap_err();
    assert!(err.to_string().contains("hash mismatch"), "{err}");
    assert!(ModelLock::load(dir.path()).unwrap().models.is_empty(), "a refused file is never recorded");
}

#[test]
fn adopts_files_already_on_disk_only_when_they_match() {
    let data = b"already-here".to_vec();
    let data_dir = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path()).unwrap();
    std::fs::write(folder.path().join("model.gguf"), &data).unwrap();

    let good = entry_for(&data, &sha(&data));
    let recs = installer::adopt_catalog(data_dir.path(), &good, folder.path()).unwrap();
    assert_eq!(recs[0].path, folder.path().join("model.gguf"), "the file stays where it is");
    assert_eq!(recs[0].trust, Trust::Pinned);

    let bad = entry_for(&data, &sha(b"other"));
    assert!(installer::adopt_catalog(data_dir.path(), &bad, folder.path()).is_err());
    let missing = entry_for(&data, &sha(&data));
    assert!(installer::adopt_catalog(data_dir.path(), &missing, data_dir.path()).is_err());
}

fn targz_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (name, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, name, *data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn untars_and_drops_the_top_folder() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("a.tar.gz");
    std::fs::write(&archive, targz_of(&[("pack/lib.dll", b"dll"), ("pack/licenses/L", b"mit")])).unwrap();
    let out = dir.path().join("out");
    assert_eq!(cogitator::fetch::untar_gz(&archive, &out).unwrap(), 2);
    assert_eq!(std::fs::read(out.join("lib.dll")).unwrap(), b"dll");
    assert_eq!(std::fs::read(out.join("licenses/L")).unwrap(), b"mit");
}

#[cfg(unix)]
fn targz_with_link(link_target: &str) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let mut h = tar::Header::new_gnu();
    h.set_size(3);
    h.set_mode(0o755);
    h.set_cksum();
    tar.append_data(&mut h, "pack/libx.0.dylib", &b"lib"[..]).unwrap();
    let mut l = tar::Header::new_gnu();
    l.set_entry_type(tar::EntryType::Symlink);
    l.set_size(0);
    l.set_mode(0o755);
    tar.append_link(&mut l, "pack/libx.dylib", link_target).unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

#[cfg(unix)]
#[test]
fn untars_links_between_siblings_and_keeps_the_executable_bit() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("a.tar.gz");
    std::fs::write(&archive, targz_with_link("libx.0.dylib")).unwrap();
    let out = dir.path().join("out");
    assert_eq!(cogitator::fetch::untar_gz(&archive, &out).unwrap(), 2);
    assert_eq!(std::fs::read(out.join("libx.dylib")).unwrap(), b"lib");
    assert_eq!(std::fs::read_link(out.join("libx.dylib")).unwrap().to_str(), Some("libx.0.dylib"));
    assert_eq!(std::fs::metadata(out.join("libx.0.dylib")).unwrap().permissions().mode() & 0o111, 0o111);
}

#[cfg(unix)]
#[test]
fn refuses_a_link_that_points_outside_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("evil.tar.gz");
    std::fs::write(&archive, targz_with_link("../../etc/passwd")).unwrap();
    let err = cogitator::fetch::untar_gz(&archive, &dir.path().join("out")).unwrap_err();
    assert!(err.to_string().contains("unsafe path"), "{err}");
}

#[test]
fn the_bundled_manifest_has_metal_builds_for_apple_silicon() {
    let m = cogitator_core::manifest::Manifest::bundled();
    for id in ["llama-cpp", "transcribe-cpp"] {
        let set = m.engine(id).unwrap().select("macos-aarch64", Some("metal")).unwrap();
        assert_eq!(set.len(), 1, "{id}");
        assert_eq!(set[0].unpack, cogitator_core::manifest::Unpack::Targz, "{id}");
    }
}

#[test]
fn refuses_tar_entries_that_escape_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("evil.tar.gz");
    // A raw header, because the builder refuses to write a name with "..".
    let mut raw = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut raw, flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let mut h = tar::Header::new_gnu();
        let name = b"pack/../../escape.txt";
        h.as_old_mut().name[..name.len()].copy_from_slice(name);
        h.set_size(3);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append(&h, &b"bad"[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    }
    std::fs::write(&archive, raw).unwrap();
    let out = dir.path().join("out");
    let err = cogitator::fetch::untar_gz(&archive, &out).unwrap_err();
    assert!(err.to_string().contains("unsafe path"), "{err}");
    assert!(!dir.path().join("escape.txt").exists());
}

#[test]
fn the_bundled_manifest_pins_the_speech_runtime() {
    let m = cogitator_core::manifest::Manifest::bundled();
    let e = m.engine("transcribe-cpp").unwrap();
    let set = e.select("windows-x86_64", Some("cuda")).unwrap();
    assert_eq!(set[0].unpack, cogitator_core::manifest::Unpack::Targz);
    let want = if cfg!(windows) {
        "transcribe.dll"
    } else if cfg!(target_os = "macos") {
        "libtranscribe.dylib"
    } else {
        "libtranscribe.so"
    };
    assert_eq!(e.binary_name(), want);
}

#[test]
fn unzips_only_the_named_files_flat() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("vendor.zip");
    std::fs::write(&archive, zip_of(&[("pack-1.0/bin/Runtime64_12.dll", b"rt"), ("pack-1.0/include/big.h", b"h"), ("pack-1.0/bin/other.dll", b"o")])).unwrap();
    let out = dir.path().join("out");
    assert_eq!(cogitator::fetch::unzip_only(&archive, &out, &["runtime64_12.dll".to_string()]).unwrap(), 1);
    assert_eq!(std::fs::read(out.join("Runtime64_12.dll")).unwrap(), b"rt");
    assert!(!out.join("other.dll").exists() && !out.join("big.h").exists());
    let err = cogitator::fetch::unzip_only(&archive, &out, &["missing.dll".to_string()]).unwrap_err();
    assert!(err.to_string().contains("missing.dll"), "{err}");
}

#[test]
fn the_speech_runtime_pins_the_cuda_12_dlls_it_needs() {
    let m = cogitator_core::manifest::Manifest::bundled();
    let set = m.engine("transcribe-cpp").unwrap().select("windows-x86_64", Some("cuda")).unwrap();
    assert_eq!(set.len(), 3);
    let kept: Vec<&str> = set.iter().flat_map(|a| a.only.iter().map(|s| s.as_str())).collect();
    assert_eq!(kept, ["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll"]);
    assert!(set.iter().all(|a| a.sha256.len() == 64));
}

#[tokio::test]
async fn install_and_download_events_record_success_failure_and_parent_links() {
    use cogitator::jobs::{JobLog, Kind, State};
    let zip = zip_of(&[(exe_name(), b"#!engine")]);
    let (base, _) = serve(vec![("fake.zip".into(), zip.clone())], true).await;
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::new();
    let log = JobLog::open(dir.path()).unwrap();
    let good = manifest_for(&base, "fake.zip", &zip, &sha(&zip));
    installer::install_engine(&client, &good, dir.path(), "fake", None, NOOP).await.unwrap();
    let other = tempfile::tempdir().unwrap();
    let bad_log = JobLog::open(other.path()).unwrap();
    let bad = manifest_for(&base, "fake.zip", &zip, &sha(b"wrong"));
    assert!(installer::install_engine(&client, &bad, other.path(), "fake", None, NOOP).await.is_err());
    for (log, terminal) in [(&log, State::Done), (&bad_log, State::Failed)] {
        let page = log.page(0).unwrap();
        for kind in [Kind::Install, Kind::Download] {
            let snapshots: Vec<_> = page.events.iter().filter(|event| event.job.kind == kind).collect();
            assert_eq!(snapshots.first().unwrap().job.state, State::Queued);
            assert_eq!(snapshots[1].job.state, State::Running);
            assert_eq!(snapshots.last().unwrap().job.state, terminal);
        }
        let install = page.events.iter().find(|event| event.job.kind == Kind::Install).unwrap();
        let download = page.events.iter().find(|event| event.job.kind == Kind::Download).unwrap();
        assert_eq!(download.job.parent_id.as_deref(), Some(install.job.id.as_str()));
        let bytes = std::fs::read(if terminal == State::Done { dir.path() } else { other.path() }.join("jobs/events.jsonl")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(&base));
    }
}
