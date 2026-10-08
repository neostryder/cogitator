use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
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
}

/// A name clients use instead of a model: the first model in the chain that can serve the request wins.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RoleConfig {
    pub name: String,
    pub chain: Vec<String>,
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
            if e.memory_mb > self.ledger.budget_mb() {
                return Err(ConfigError::Invalid(format!(
                    "engine {} needs {} MB but the ledger budget is {} MB",
                    e.id,
                    e.memory_mb,
                    self.ledger.budget_mb()
                )));
            }
        }
        let mut names = std::collections::HashSet::new();
        for r in &self.roles {
            if r.name.trim().is_empty() || r.chain.is_empty() {
                return Err(ConfigError::Invalid("a role needs a name and at least one model".into()));
            }
            if ids.contains(r.name.as_str()) || !names.insert(r.name.as_str()) {
                return Err(ConfigError::Invalid(format!("role name {} is already used", r.name)));
            }
            for m in &r.chain {
                if !ids.contains(m.as_str()) {
                    return Err(ConfigError::Invalid(format!("role {} names unknown model {m}", r.name)));
                }
            }
        }
        Ok(())
    }
}
