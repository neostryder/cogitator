//! The management UI's static files, compiled into the binary, plus the installable-app pieces (manifest, service worker, icons).
//! None of it holds a secret; the page asks for a key.

use crate::icon::{self, Dot, Form, Look};
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const INDEX: &str = include_str!("../ui/index.html");
const CSS: &str = include_str!("../ui/cabinet.css");
const CABINET_JS: &str = include_str!("../ui/cabinet.js");
const VIEWS_JS: &str = include_str!("../ui/views.js");
const BROWSE_JS: &str = include_str!("../ui/browse.js");
const MEDIA_JS: &str = include_str!("../ui/media.js");
const SEARCH_TABLE_JS: &str = include_str!("../ui/search-table.js");
const MODELPAGE_JS: &str = include_str!("../ui/modelpage.js");
const SHARING_JS: &str = include_str!("../ui/sharing.js");
const FIXTURES_JS: &str = include_str!("../ui/fixtures.js");
const MANIFEST: &str = include_str!("../ui/manifest.webmanifest");
const SERVICE_WORKER: &str = include_str!("../ui/sw.js");
const APP_ICONS: [(&str, &[u8]); 5] = [
    ("icon-192.png", include_bytes!("../ui/icons/icon-192.png")),
    ("icon-512.png", include_bytes!("../ui/icons/icon-512.png")),
    ("icon-maskable-512.png", include_bytes!("../ui/icons/icon-maskable-512.png")),
    ("apple-touch-icon.png", include_bytes!("../ui/icons/apple-touch-icon.png")),
    ("app.ico", include_bytes!("../ui/icons/app.ico")),
];
const TOUCH_ICON: &[u8] = include_bytes!("../ui/icons/apple-touch-icon.jpg");
const FONTS_CSS: &str = include_str!("../ui/fonts/fonts.css");
const FONT_FILES: [(&str, &[u8]); 4] = [
    ("fonts/ibm-plex-mono-400.woff2", include_bytes!("../ui/fonts/ibm-plex-mono-400.woff2")),
    ("fonts/ibm-plex-mono-500.woff2", include_bytes!("../ui/fonts/ibm-plex-mono-500.woff2")),
    ("fonts/ibm-plex-sans.woff2", include_bytes!("../ui/fonts/ibm-plex-sans.woff2")),
    ("fonts/marcellus-sc-400.woff2", include_bytes!("../ui/fonts/marcellus-sc-400.woff2")),
];

struct Asset {
    body: Vec<u8>,
    mime: &'static str,
    etag: String,
    cache: &'static str,
}

fn etag_of(body: &[u8]) -> String {
    let digest = Sha256::digest(body);
    format!("\"{}\"", hex::encode(&digest[..12]))
}

/// The page with its home-screen icons carried inline. A phone fetches linked icons in a separate process that holds no sign-in
/// cookie, so a host behind a login gate would answer the login page and the saved app would get a monogram.
fn page(html: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let touch = format!("data:image/jpeg;base64,{}", b64.encode(TOUCH_ICON));
    let favicon = format!("data:image/svg+xml;base64,{}", b64.encode(icon::svg(&Look::tray(true, 0.0, Dot::None))));
    html.replace("__TOUCH_ICON__", &touch).replace("__FAVICON__", &favicon)
}

/// A short stamp of every UI file, so the service worker's cache changes with each build.
fn build_stamp() -> &'static str {
    static STAMP: OnceLock<String> = OnceLock::new();
    STAMP.get_or_init(|| {
        let mut hasher = Sha256::new();
        for part in [INDEX, CSS, CABINET_JS, VIEWS_JS, BROWSE_JS, MEDIA_JS, SEARCH_TABLE_JS, MODELPAGE_JS, FIXTURES_JS, MANIFEST, SERVICE_WORKER, FONTS_CSS] {
            hasher.update(part.as_bytes());
        }
        hex::encode(&hasher.finalize()[..6])
    })
}

fn make(body: Vec<u8>, mime: &'static str, cache: &'static str) -> Asset {
    let etag = etag_of(&body);
    Asset { body, mime, etag, cache }
}

fn cache() -> &'static Mutex<HashMap<String, Arc<Asset>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Asset>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

const REVALIDATE: &str = "no-cache";
const DAY: &str = "public, max-age=86400";

/// Build one asset by name. `query` only matters for the drawn icon.
fn build(name: &str, query: &HashMap<String, String>) -> Option<Asset> {
    let text = |s: &str, mime| make(s.as_bytes().to_vec(), mime, REVALIDATE);
    match name {
        "index.html" => Some(make(page(INDEX).into_bytes(), "text/html; charset=utf-8", REVALIDATE)),
        "cabinet.css" => Some(text(CSS, "text/css; charset=utf-8")),
        "cabinet.js" => Some(text(CABINET_JS, "text/javascript; charset=utf-8")),
        "views.js" => Some(text(VIEWS_JS, "text/javascript; charset=utf-8")),
        "browse.js" => Some(text(BROWSE_JS, "text/javascript; charset=utf-8")),
        "media.js" => Some(text(MEDIA_JS, "text/javascript; charset=utf-8")),
        "search-table.js" => Some(text(SEARCH_TABLE_JS, "text/javascript; charset=utf-8")),
        "modelpage.js" => Some(text(MODELPAGE_JS, "text/javascript; charset=utf-8")),
        "sharing.js" => Some(text(SHARING_JS, "text/javascript; charset=utf-8")),
        "fixtures.js" => Some(text(FIXTURES_JS, "text/javascript; charset=utf-8")),
        "manifest.webmanifest" => Some(text(MANIFEST, "application/manifest+json")),
        "fonts/fonts.css" => Some(text(FONTS_CSS, "text/css; charset=utf-8")),
        "sw.js" => {
            let body = SERVICE_WORKER.replace("__BUILD__", build_stamp());
            Some(make(body.into_bytes(), "text/javascript; charset=utf-8", REVALIDATE))
        }
        "icon.svg" => {
            let form = match query.get("form").map(String::as_str) {
                Some("app") => Form::App,
                Some("maskable") => Form::Maskable,
                _ => Form::Tray,
            };
            let dot = match query.get("dot").map(String::as_str) {
                Some("amber") => Dot::Amber,
                Some("red") => Dot::Red,
                _ => Dot::None,
            };
            let ledger = query.get("ledger").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
            let open = query.get("open").map(|v| v != "0").unwrap_or(true);
            Some(make(icon::svg(&Look { form, open, ledger, dot }).into_bytes(), "image/svg+xml", "public, max-age=300"))
        }
        "icon-192.png" | "icon-512.png" | "icon-maskable-512.png" | "apple-touch-icon.png" | "app.ico" => {
            let (_, bytes) = APP_ICONS.iter().find(|(n, _)| *n == name)?;
            let mime = if name.ends_with(".ico") { "image/x-icon" } else { "image/png" };
            Some(make(bytes.to_vec(), mime, DAY))
        }
        "favicon.ico" => icon::ico(&Look::tray(true, 0.0, Dot::None), &[16, 32, 48]).map(|b| make(b, "image/x-icon", DAY)),
        other => FONT_FILES.iter().find(|(n, _)| *n == other).map(|(_, bytes)| make(bytes.to_vec(), "font/woff2", "public, max-age=31536000, immutable")),
    }
}

/// While working on the UI, COGITATOR_UI_DIR serves the text files from disk so an edit shows on reload.
fn from_disk(name: &str) -> Option<Asset> {
    let dir = std::env::var("COGITATOR_UI_DIR").ok()?;
    let mime = match name {
        "index.html" => "text/html; charset=utf-8",
        "cabinet.css" => "text/css; charset=utf-8",
        "cabinet.js" | "views.js" | "browse.js" | "media.js" | "search-table.js" | "modelpage.js" | "sharing.js" | "fixtures.js" | "sw.js" => "text/javascript; charset=utf-8",
        "manifest.webmanifest" => "application/manifest+json",
        _ => return None,
    };
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join(name)).ok()?;
    let text = if name == "index.html" { page(&text) } else { text.replace("__BUILD__", "dev") };
    Some(make(text.into_bytes(), mime, REVALIDATE))
}

pub async fn asset(path: Option<Path<String>>, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let name = path.map(|p| p.0).filter(|p| !p.is_empty()).unwrap_or_else(|| "index.html".into());
    let asset = match from_disk(&name) {
        Some(a) => Arc::new(a),
        None => {
            // The drawn icon varies by query, so it is rebuilt each time; everything else is built once.
            let key = if name == "icon.svg" { None } else { Some(name.clone()) };
            if let Some(hit) = key.as_ref().and_then(|k| cache().lock().ok()?.get(k).cloned()) {
                hit
            } else {
                let Some(built) = build(&name, &query) else {
                    return StatusCode::NOT_FOUND.into_response();
                };
                let built = Arc::new(built);
                if let Some(k) = key
                    && let Ok(mut map) = cache().lock()
                {
                    map.insert(k, built.clone());
                }
                built
            }
        }
    };
    let matches = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim() == asset.etag));
    let mut response = if matches { StatusCode::NOT_MODIFIED.into_response() } else { asset.body.clone().into_response() };
    let h = response.headers_mut();
    if !matches {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(asset.mime));
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(asset.cache));
    if let Ok(v) = HeaderValue::from_str(&asset.etag) {
        h.insert(header::ETAG, v);
    }
    if name == "sw.js" {
        h.insert("service-worker-allowed", HeaderValue::from_static("/"));
    }
    response
}
