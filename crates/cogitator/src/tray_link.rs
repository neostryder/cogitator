//! How the tray reaches a gateway: its saved settings, the secrets kept in the operating system's credential store, and the few
//! requests it makes. The tray is an ordinary client. It holds a manage key, and when it goes through Cloudflare Access to a public
//! address such as cogitator.example.com it also sends an Access service token. Several addresses can be saved; the first one that
//! answers is used, so a machine at home reaches the gateway directly and one away reaches it through the public name.

use crate::tray::{Inputs, Restored};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SERVICE: &str = "dev.neostryder.cogitator-tray";
const KEY_USER: &str = "manage-key";
const ACCESS_USER: &str = "access-secret";

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct Config {
    /// Gateway addresses, most preferred first.
    #[serde(default)]
    pub urls: Vec<String>,
    /// The Access service token's client id; the secret is in the credential store. Sent only to https addresses.
    #[serde(default)]
    pub access_id: String,
}

/// Where the settings live: the per-user folder of the platform.
pub fn config_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    if cfg!(windows) {
        var("APPDATA").unwrap_or_else(std::env::temp_dir).join("Cogitator")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config"))).unwrap_or_else(std::env::temp_dir).join("cogitator")
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("tray.json")
}

pub fn load_config() -> Config {
    std::fs::read_to_string(config_path()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

pub fn save_config(config: &Config) -> Result<(), String> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let temp = dir.join("tray.json.tmp");
    std::fs::write(&temp, serde_json::to_string_pretty(config).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&temp, config_path()).map_err(|e| e.to_string())
}

fn secret(user: &str) -> Option<String> {
    keyring::Entry::new(SERVICE, user).ok()?.get_password().ok().filter(|s| !s.is_empty())
}

fn store(user: &str, value: &str) -> Result<(), String> {
    keyring::Entry::new(SERVICE, user).and_then(|e| e.set_password(value)).map_err(|e| e.to_string())
}

pub fn load_key() -> Option<String> {
    secret(KEY_USER)
}

pub fn store_key(key: &str) -> Result<(), String> {
    store(KEY_USER, key)
}

pub fn load_access_secret() -> Option<String> {
    secret(ACCESS_USER)
}

pub fn store_access_secret(value: &str) -> Result<(), String> {
    store(ACCESS_USER, value)
}

/// Whether plain http is fine for this host: the machine itself or the home network, where a key does not cross the internet.
fn on_the_home_network(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => host == "localhost" || !host.contains('.') || [".local", ".lan", ".home.arpa"].iter().any(|s| host.ends_with(s)),
    }
}

/// A gateway address as a base with no trailing slash. A key only goes over https, or over http to the home network.
pub fn normalize_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed).map_err(|_| format!("{raw:?} is not a valid address"))?;
    let host = url.host_str().ok_or("the address has no host")?;
    match url.scheme() {
        "https" => {}
        "http" if on_the_home_network(host) => {}
        _ => return Err("a key only goes over https, or over http to a machine on the home network".to_string()),
    }
    if !(url.path() == "/" || url.path().is_empty()) || url.query().is_some() {
        return Err("the address must not include a path".to_string());
    }
    Ok(trimmed.to_string())
}

/// Why the gateway could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Nothing answered.
    Unreachable(String),
    /// Cloudflare Access turned the request away: a missing or wrong service token, or a policy that does not list it.
    Access,
    /// The gateway answered and refused the key.
    Key,
    Other(u16),
}

impl Fault {
    pub fn say(&self) -> String {
        match self {
            Fault::Unreachable(why) => format!("cannot reach the gateway ({why})"),
            Fault::Access => "Cloudflare Access turned down the service token".to_string(),
            Fault::Key => "the gateway refused the manage key".to_string(),
            Fault::Other(status) => format!("the gateway answered HTTP {status}"),
        }
    }

    /// A fault that means the settings are wrong beats one that may be a passing outage when several addresses failed.
    fn weight(&self) -> u8 {
        match self {
            Fault::Access | Fault::Key => 2,
            Fault::Other(_) => 1,
            Fault::Unreachable(_) => 0,
        }
    }
}

/// Sorts an answer into a fault, or none when it is a success. The gateway's own refusals carry JSON; Access's carry a redirect or
/// an HTML page.
pub fn classify(status: u16, json_body: bool) -> Option<Fault> {
    match status {
        200..=299 => None,
        300..=399 => Some(Fault::Access),
        401 | 403 if json_body => Some(Fault::Key),
        401 | 403 => Some(Fault::Access),
        other => Some(Fault::Other(other)),
    }
}

/// What the tray can ask the gateway to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    PauseGate(u64),
    ResumeGate,
    FreeGpu,
    /// Release the memory lease that has this id.
    EndLease(String),
}

/// The tray's view of the connection, shared between the task that reads the gateway and the window thread that draws it.
#[derive(Debug, Clone)]
pub struct Shared {
    pub inputs: Inputs,
    /// The address in use, once one has answered.
    pub url: Option<String>,
}

impl Default for Shared {
    fn default() -> Self {
        Shared { inputs: Inputs::offline("connecting"), url: None }
    }
}

pub struct Link {
    config: Config,
    key: String,
    access_secret: Option<String>,
    api: reqwest::Client,
    live: reqwest::Client,
}

fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).user_agent(concat!("cogitator-tray/", env!("CARGO_PKG_VERSION"))).connect_timeout(Duration::from_secs(5))
}

/// Takes the complete `data:` frames off the front of a stream buffer and leaves any partial one in place.
pub fn take_frames(buf: &mut Vec<u8>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
        let block: Vec<u8> = buf.drain(..end + 2).collect();
        let text = String::from_utf8_lossy(&block);
        let data: String = text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect::<Vec<_>>().join("\n");
        if let Ok(doc) = serde_json::from_str(&data) {
            out.push(doc);
        }
    }
    out
}

impl Link {
    pub fn new(config: Config, key: String, access_secret: Option<String>) -> Link {
        Link {
            config,
            key,
            access_secret,
            api: builder().timeout(Duration::from_secs(12)).build().expect("the HTTP client builds"),
            live: builder().read_timeout(Duration::from_secs(20)).build().expect("the HTTP client builds"),
        }
    }

    /// Reads the saved settings and secrets, or says what is missing.
    pub fn from_saved() -> Result<Link, String> {
        let config = load_config();
        if config.urls.is_empty() {
            return Err("not set up yet: run cogitator-tray setup".to_string());
        }
        let key = load_key().ok_or("the manage key is missing: run cogitator-tray setup")?;
        Ok(Link::new(config.clone(), key, load_access_secret()))
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The public address when one is saved (the one the browser opens), otherwise the first.
    pub fn cabinet_url(&self, active: Option<&str>) -> String {
        self.config.urls.iter().find(|u| u.starts_with("https://")).map(String::as_str).or(active).or(self.config.urls.first().map(String::as_str)).unwrap_or("").to_string()
    }

    fn request(&self, client: &reqwest::Client, base: &str, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut builder = client.request(method, format!("{base}{path}")).bearer_auth(&self.key);
        // The token goes only to https: it is for Cloudflare, and a plain-http address is on the home network.
        if base.starts_with("https://")
            && !self.config.access_id.is_empty()
            && let Some(secret) = &self.access_secret
        {
            builder = builder.header("CF-Access-Client-Id", &self.config.access_id).header("CF-Access-Client-Secret", secret);
        }
        builder
    }

    async fn get_json(&self, base: &str, path: &str) -> Result<Value, Fault> {
        let resp = self.request(&self.api, base, reqwest::Method::GET, path).send().await.map_err(|e| Fault::Unreachable(e.without_url().to_string()))?;
        let status = resp.status().as_u16();
        let is_json = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("json"));
        if let Some(fault) = classify(status, is_json) {
            return Err(fault);
        }
        resp.json().await.map_err(|_| Fault::Other(status))
    }

    async fn open_stream(&self, base: &str) -> Result<reqwest::Response, Fault> {
        let resp = self.request(&self.live, base, reqwest::Method::GET, "/api/v1/stream").send().await.map_err(|e| Fault::Unreachable(e.without_url().to_string()))?;
        let is_json = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("json"));
        match classify(resp.status().as_u16(), is_json) {
            None => Ok(resp),
            Some(fault) => Err(fault),
        }
    }

    /// Asks the gateway to do something at the address in use.
    pub async fn act(&self, base: &str, action: Action) -> Result<(), String> {
        let (path, body) = match action {
            Action::PauseGate(minutes) => ("/api/v1/gate/pause".to_string(), Some(json!({"minutes": minutes}))),
            Action::ResumeGate => ("/api/v1/gate/resume".to_string(), None),
            Action::FreeGpu => ("/api/v1/yield".to_string(), None),
            Action::EndLease(id) => (format!("/api/v1/lease/{id}/release"), None),
        };
        let mut req = self.request(&self.api, base, reqwest::Method::POST, &path);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await.map_err(|e| e.without_url().to_string())?;
        let is_json = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("json"));
        match classify(resp.status().as_u16(), is_json) {
            None => Ok(()),
            Some(fault) => Err(fault.say()),
        }
    }

    /// Tries each saved address in order; the first that opens the stream wins. When none does, the fault that most likely means
    /// the settings are wrong is the one reported.
    async fn connect(&self) -> Result<(String, reqwest::Response), Fault> {
        let mut worst: Option<Fault> = None;
        for base in &self.config.urls {
            match self.open_stream(base).await {
                Ok(resp) => return Ok((base.clone(), resp)),
                Err(fault) => {
                    if worst.as_ref().is_none_or(|w| fault.weight() > w.weight()) {
                        worst = Some(fault);
                    }
                }
            }
        }
        Err(worst.unwrap_or_else(|| Fault::Unreachable("no address is saved".to_string())))
    }

    /// Reads the fleet once, for `status` and for checking the settings: the address that answered and what it showed.
    pub async fn probe(&self) -> Result<(String, Inputs), Fault> {
        let (base, mut resp) = self.connect().await?;
        let mut buf = Vec::new();
        loop {
            let chunk = resp.chunk().await.map_err(|e| Fault::Unreachable(e.without_url().to_string()))?.ok_or_else(|| Fault::Unreachable("the stream ended".to_string()))?;
            buf.extend_from_slice(&chunk);
            if let Some(doc) = take_frames(&mut buf).last() {
                let gate = self.get_json(&base, "/api/v1/gate").await.ok();
                return Ok((base, Inputs::from_doc(doc, gate.as_ref())));
            }
        }
    }

    /// Keeps `shared` current until the task is dropped: reads the live stream, polls the gate beside it, and reconnects when the
    /// connection ends.
    pub async fn watch(self: Arc<Self>, shared: Arc<Mutex<Shared>>) {
        let mut restored = Restored::default();
        loop {
            match self.connect().await {
                Err(fault) => {
                    *shared.lock().unwrap() = Shared { inputs: Inputs::offline(fault.say()), url: None };
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                Ok((base, mut resp)) => {
                    let mut buf = Vec::new();
                    let mut gate: Option<Value> = None;
                    let mut last_gate = None::<tokio::time::Instant>;
                    loop {
                        let chunk = match resp.chunk().await {
                            Ok(Some(chunk)) => chunk,
                            Ok(None) => break,
                            Err(e) => {
                                tracing::info!(error = %e.without_url(), "the stream ended");
                                break;
                            }
                        };
                        buf.extend_from_slice(&chunk);
                        let frames = take_frames(&mut buf);
                        if frames.is_empty() {
                            continue;
                        }
                        if last_gate.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                            gate = self.get_json(&base, "/api/v1/gate").await.ok().or(gate);
                            last_gate = Some(tokio::time::Instant::now());
                        }
                        if let Some(doc) = frames.last() {
                            let mut inputs = Inputs::from_doc(doc, gate.as_ref());
                            inputs.restored = restored.note(&inputs.restoring, &inputs.loaded, std::time::Instant::now());
                            *shared.lock().unwrap() = Shared { inputs, url: Some(base.clone()) };
                        }
                    }
                    *shared.lock().unwrap() = Shared { inputs: Inputs::offline("the connection dropped, reconnecting"), url: None };
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_only_goes_over_https_or_to_the_home_network() {
        assert_eq!(normalize_url(" https://cogitator.example.com/ ").unwrap(), "https://cogitator.example.com");
        let private_ip = std::net::Ipv4Addr::new(172, 16, 0, 1);
        assert!(normalize_url(&format!("http://{private_ip}:8470")).is_ok());
        for ok in ["http://127.0.0.1:8470", "http://alpha:8470", "https://192.0.2.20:8470", "http://localhost:8470", "http://charlie.local:8470", "http://[::1]:8470"] {
            assert!(normalize_url(ok).is_ok(), "{ok}");
        }
        for bad in ["http://cogitator.example.com", "http://192.0.2.20:8470", "http://8.8.8.8:8470", "cogitator.example.com", "https://cogitator.example.com/api", "ftp://alpha"] {
            assert!(normalize_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_answer_is_sorted_into_the_fault_that_says_what_to_fix() {
        assert_eq!(classify(200, true), None);
        assert_eq!(classify(302, false), Some(Fault::Access), "Access redirects a caller it does not know");
        assert_eq!(classify(403, false), Some(Fault::Access), "Access's own refusal is a page, not JSON");
        assert_eq!(classify(401, true), Some(Fault::Key), "the gateway's own refusal is JSON");
        assert_eq!(classify(500, true), Some(Fault::Other(500)));
        assert!(Fault::Access.weight() > Fault::Unreachable("x".into()).weight());
    }

    #[test]
    fn frames_are_taken_whole_and_a_partial_one_waits() {
        let mut buf = b"data: {\"a\":1}\n\ndata: {\"b\"".to_vec();
        assert_eq!(take_frames(&mut buf), vec![json!({"a": 1})]);
        assert_eq!(buf, b"data: {\"b\"".to_vec());
        buf.extend_from_slice(b":2}\n\n: keepalive\n\n");
        assert_eq!(take_frames(&mut buf), vec![json!({"b": 2})], "a comment frame carries no data");
        assert!(buf.is_empty());
    }

    #[test]
    fn the_browser_opens_the_public_name_when_one_is_saved() {
        let link = Link::new(Config { urls: vec!["http://127.0.0.1:8470".into(), "https://cogitator.example.com".into()], access_id: String::new() }, "k".into(), None);
        assert_eq!(link.cabinet_url(Some("http://127.0.0.1:8470")), "https://cogitator.example.com");
        let local = Link::new(Config { urls: vec!["http://alpha:8470".into()], access_id: String::new() }, "k".into(), None);
        assert_eq!(local.cabinet_url(None), "http://alpha:8470");
    }
}
