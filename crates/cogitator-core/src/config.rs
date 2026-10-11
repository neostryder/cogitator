use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    /// This machine's name in the fleet. Responses say which host served them, and peers know it by this name.
    #[serde(default)]
    pub name: Option<String>,
    /// Other Cogitators this one may hand work to. A role chain names them as `model@peer`.
    #[serde(default)]
    pub peers: Vec<PeerConfig>,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub ledger: LedgerConfig,
    #[serde(default)]
    pub engines: Vec<EngineConfig>,
    #[serde(default)]
    pub roles: Vec<RoleConfig>,
    /// How to serve an installed catalog model that has no `[[engines]]` entry, by catalog kind
    /// (`text`, `vision`, `embedding`, `speech`). A kind with no template is never registered.
    #[serde(default)]
    pub register: std::collections::HashMap<String, RegisterTemplate>,
    /// The first port tried for registered engines.
    #[serde(default = "default_port_base")]
    pub register_port_base: u16,
    /// When the GPU may be used by engines marked `gated`. Unset, nothing is gated.
    #[serde(default)]
    pub gate: Option<GateConfig>,
}

/// The load gate for a desktop GPU: a gated engine loads only while the person is away, no game is running, and enough
/// video memory is free. Background (low-class) callers wait for the person to be away; everyone waits for a game and for memory.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GateConfig {
    /// Seconds without keyboard or mouse input before background work may load a gated engine.
    #[serde(default = "default_gate_idle")]
    pub idle_secs: u64,
    /// Video memory that must stay free after a gated engine loads, in MB, for the desktop and anything else running.
    #[serde(default = "default_gate_headroom")]
    pub vram_headroom_mb: u64,
    /// Executable names (matched without regard to case) that close the gate to every caller and unload idle gated engines while they run.
    #[serde(default)]
    pub games: Vec<String>,
    /// Show a desktop notice when the person returns while a gated engine is still loaded.
    #[serde(default = "default_true")]
    pub notify: bool,
}

fn default_gate_idle() -> u64 {
    300
}

fn default_gate_headroom() -> u64 {
    3000
}

fn default_true() -> bool {
    true
}

/// An engine recipe. `${PORT}` and `${MODEL}` are replaced in `args`; `${MMPROJ_ARGS}` becomes
/// `--mmproj <file>` when the catalog entry has a projector file and nothing otherwise.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RegisterTemplate {
    pub command: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_idle")]
    pub idle_ttl_secs: u64,
    #[serde(default = "default_health_path")]
    pub health_path: String,
    #[serde(default = "default_startup")]
    pub startup_timeout_secs: u64,
    /// Engines registered from this template are subject to the load gate.
    #[serde(default)]
    pub gated: bool,
}

/// Another Cogitator on the network. The key needs `infer` scope, and `manage` as well to show the peer's ledger.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PeerConfig {
    pub name: String,
    /// Base address of the peer's gateway, for example `http://192.168.2.154:8470`.
    pub url: String,
    /// The key this host presents to the peer. Prefer `key_file`, so the secret stays out of the config.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub key_file: Option<PathBuf>,
}

/// Whether a role may be served by a model other than the first in its chain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Degrade {
    /// A weaker model may answer when the first cannot (the response says it did).
    #[default]
    Ok,
    /// Only the first model, on any host that has it, may answer; otherwise the request fails.
    Refuse,
}

/// A name clients use instead of a model: the first model in the chain that can serve the request wins.
/// A member is a local model id, or `model@peer` for a model on another machine.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RoleConfig {
    pub name: String,
    pub chain: Vec<String>,
    #[serde(default)]
    pub degrade: Degrade,
    /// Send each request to the member with the fewest requests in flight instead of always trying the first.
    /// Ties keep the order of the chain, so the first member still wins when everything is idle.
    #[serde(default)]
    pub spread: bool,
}

/// Splits a chain member into its model and the peer it lives on, if any.
pub fn split_member(member: &str) -> (&str, Option<&str>) {
    match member.rsplit_once('@') {
        Some((model, peer)) if !model.is_empty() && !peer.is_empty() => (model, Some(peer)),
        _ => (member, None),
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LedgerConfig {
    pub total_mb: u64,
    pub floor_mb: u64,
}

impl Default for LedgerConfig {
    fn default() -> Self {
        Self { total_mb: 8192, floor_mb: 1024 }
    }
}

impl LedgerConfig {
    pub fn budget_mb(&self) -> u64 {
        self.total_mb.saturating_sub(self.floor_mb)
    }
}

/// One served model and the local process that serves it. `${PORT}` in args is replaced at spawn.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EngineConfig {
    pub id: String,
    pub command: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    pub port: u16,
    pub memory_mb: u64,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_idle")]
    pub idle_ttl_secs: u64,
    #[serde(default = "default_health_path")]
    pub health_path: String,
    #[serde(default = "default_startup")]
    pub startup_timeout_secs: u64,
    /// Working folder for the process; a Python app that finds its files beside itself needs this.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Extra environment for the process. `${PORT}` in a value is replaced like it is in `args`.
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    /// KEY=VALUE files read in order into the process environment before `env` (so `env` wins; later files beat earlier
    /// ones; `#` lines and missing files are skipped). It lets a service keep its settings, secrets included, in its own
    /// file while Cogitator launches it directly, with no shell between the service and Cogitator's job.
    #[serde(default)]
    pub env_files: Vec<PathBuf>,
    /// An always-on service rather than a model that loads on demand: it starts with Cogitator, is never
    /// idled out or swept up by a manual yield, and is started again when it dies. It still counts on the ledger.
    #[serde(default)]
    pub resident: bool,
    /// Other model names this engine answers to. A trailing `*` matches a prefix, so `laya:*` routes every
    /// adapter name to one Laya server.
    #[serde(default)]
    pub serves: Vec<String>,
    /// The model name the engine's own API expects, sent in place of the name the client asked for (Apple's `fm serve`
    /// only knows `system`, for example). Unset, the body goes through untouched.
    #[serde(default)]
    pub upstream_model: Option<String>,
    /// Lets clients reach this engine's own paths at `/v1/cogitator/app/<id>/<path>`, for services whose
    /// API has no `model` field (a classifier, for example). Off by default, so a model engine's raw
    /// endpoints are never exposed.
    #[serde(default)]
    pub passthrough: bool,
    /// A guest on a shared device: always on like `resident`, but it counts as zero on the memory ledger because it
    /// gives the device back on its own when something else needs it (Laya's load gate on a GPU). Implies `resident`.
    #[serde(default)]
    pub elastic: bool,
    /// For an elastic engine: a GET path whose JSON answer says whether it has stepped aside (`busy` true or `ready` false).
    #[serde(default)]
    pub status_path: Option<String>,
    /// JSON fields added to a request body when the client did not send them. Apple's `fm serve` streams unless told not to,
    /// so `body_defaults = { stream = false }` gives it the OpenAI default of a single JSON answer.
    #[serde(default)]
    pub body_defaults: std::collections::BTreeMap<String, serde_json::Value>,
    /// Subject to the `[gate]`: loads only while the person is away, no game runs, and video memory is free.
    #[serde(default)]
    pub gated: bool,
}

impl EngineConfig {
    /// What this engine counts for on the memory ledger: an elastic one counts for nothing.
    pub fn ledger_mb(&self) -> u64 {
        if self.elastic { 0 } else { self.memory_mb }
    }

    /// True when this engine answers to `name`, by an exact entry in `serves` or a `prefix*` entry.
    pub fn serves_name(&self, name: &str) -> bool {
        self.serves.iter().any(|s| match s.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => s == name,
        })
    }
}

fn default_listen() -> String {
    "127.0.0.1:8470".into()
}
fn default_port_base() -> u16 {
    18200
}
fn default_priority() -> u8 {
    1
}
fn default_idle() -> u64 {
    600
}
fn default_health_path() -> String {
    "/health".into()
}
fn default_startup() -> u64 {
    120
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config: {0}")]
    Read(#[from] std::io::Error),
    #[error("invalid config: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid config: {0}")]
    Invalid(String),
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path)?;
        let cfg: Config = toml::from_str(&text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut ids = std::collections::HashSet::new();
        let mut ports = std::collections::HashSet::new();
        for e in &self.engines {
            if e.id.trim().is_empty() {
                return Err(ConfigError::Invalid("engine id is empty".into()));
            }
            if !ids.insert(e.id.as_str()) {
                return Err(ConfigError::Invalid(format!("duplicate engine id {}", e.id)));
            }
            if !ports.insert(e.port) {
                return Err(ConfigError::Invalid(format!("duplicate engine port {}", e.port)));
            }
            if e.ledger_mb() > self.ledger.budget_mb() {
                return Err(ConfigError::Invalid(format!(
                    "engine {} needs {} MB but the ledger budget is {} MB",
                    e.id,
                    e.memory_mb,
                    self.ledger.budget_mb()
                )));
            }
        }
        let mut peer_names = std::collections::HashSet::new();
        for p in &self.peers {
            if p.name.trim().is_empty() || p.name.contains('@') {
                return Err(ConfigError::Invalid(format!("peer name {:?} is not usable", p.name)));
            }
            if !peer_names.insert(p.name.as_str()) {
                return Err(ConfigError::Invalid(format!("duplicate peer {}", p.name)));
            }
            if Some(p.name.as_str()) == self.name.as_deref() {
                return Err(ConfigError::Invalid(format!("peer {} has this machine's own name", p.name)));
            }
            if !(p.url.starts_with("http://") || p.url.starts_with("https://")) {
                return Err(ConfigError::Invalid(format!("peer {} needs an http or https url", p.name)));
            }
            if p.key.is_some() && p.key_file.is_some() {
                return Err(ConfigError::Invalid(format!("peer {} sets both key and key_file", p.name)));
            }
        }
        let catalog = crate::catalog::Catalog::bundled();
        let mut names = std::collections::HashSet::new();
        for r in &self.roles {
            if r.name.trim().is_empty() || r.chain.is_empty() {
                return Err(ConfigError::Invalid("a role needs a name and at least one model".into()));
            }
            if r.name.contains('@') {
                return Err(ConfigError::Invalid(format!("role name {} may not contain @", r.name)));
            }
            // A role may share its name with an engine only when its chain names that engine, so the engine is not shadowed.
            if (ids.contains(r.name.as_str()) && !r.chain.contains(&r.name)) || !names.insert(r.name.as_str()) {
                return Err(ConfigError::Invalid(format!("role name {} is already used", r.name)));
            }
            for m in &r.chain {
                if let (model, Some(peer)) = split_member(m) {
                    if !peer_names.contains(peer) || model.contains('@') {
                        return Err(ConfigError::Invalid(format!("role {} names {m}, but there is no peer {peer}", r.name)));
                    }
                    continue;
                }
                // A catalog model with a registration template becomes an engine once installed, so a role may name it before then.
                let registrable = catalog.models.iter().any(|c| c.id == *m && self.register.contains_key(&c.kind));
                if !ids.contains(m.as_str()) && !registrable {
                    return Err(ConfigError::Invalid(format!("role {} names unknown model {m}", r.name)));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(role_members: &str, with_template: bool) -> Config {
        let template = if with_template { "[register.speech-diarize]\ncommand = \"asr\"\nargs = [\"--model\", \"${MODEL}\"]\n" } else { "" };
        let text = format!(
            "listen = \"127.0.0.1:1\"\ndata_dir = \"d\"\n[ledger]\ntotal_mb = 1000\nfloor_mb = 0\n{template}\n[[roles]]\nname = \"diarize\"\nchain = [{role_members}]\n"
        );
        toml::from_str(&text).expect("test config parses")
    }

    #[test]
    fn a_role_may_name_a_catalog_model_that_will_register_once_installed() {
        assert!(config("\"moss-transcribe-diarize\"", true).validate().is_ok());
    }

    #[test]
    fn a_role_naming_a_catalog_model_with_no_template_or_a_stranger_is_refused() {
        assert!(config("\"moss-transcribe-diarize\"", false).validate().is_err());
        assert!(config("\"no-such-model\"", true).validate().is_err());
    }

    fn fleet(chain: &str, peers: &str) -> Result<(), ConfigError> {
        let text = format!(
            "listen = \"127.0.0.1:1\"
data_dir = \"d\"
name = \"eru\"
{peers}
[[roles]]
name = \"main\"
chain = [{chain}]
"
        );
        toml::from_str::<Config>(&text).expect("test config parses").validate()
    }

    const BILBO: &str = "[[peers]]
name = \"bilbo\"
url = \"http://192.168.2.154:8470\"
";

    #[test]
    fn a_role_may_name_a_model_on_a_declared_peer() {
        assert!(fleet("\"gemma@bilbo\"", BILBO).is_ok());
        assert_eq!(split_member("gemma@bilbo"), ("gemma", Some("bilbo")));
        assert_eq!(split_member("gemma"), ("gemma", None));
    }

    #[test]
    fn a_member_on_an_undeclared_peer_or_a_bad_peer_is_refused() {
        assert!(fleet("\"gemma@gamemaster\"", BILBO).is_err());
        assert!(fleet("\"gemma@bilbo\"", "[[peers]]
name = \"bilbo\"
url = \"192.168.2.154\"
").is_err());
        assert!(fleet("\"gemma@eru\"", "[[peers]]
name = \"eru\"
url = \"http://x:1\"
").is_err());
        let twice = format!("{BILBO}{BILBO}");
        assert!(fleet("\"gemma@bilbo\"", &twice).is_err());
    }
}
