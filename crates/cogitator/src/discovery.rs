//! The discovery document: where the gateway is, which models and roles it serves, and how to talk to it.
//! The host writes it to `discovery.json` in its data folder and serves the same text at
//! `/v1/cogitator/discovery`, so consumers read one place and never hard-code an address.

use crate::manager::Manager;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("discovery.json")
}

pub fn build(manager: &Manager, listen: &str) -> Value {
    let host = listen.replacen("0.0.0.0", "127.0.0.1", 1).replacen("[::]", "127.0.0.1", 1);
    let gateway = format!("http://{host}");
    let models: Vec<Value> = manager
        .model_ids()
        .into_iter()
        .filter_map(|id| {
            let cfg = manager.engine_config(&id)?;
            Some(json!({"id": id, "memory_mb": cfg.memory_mb, "priority": cfg.priority}))
        })
        .collect();
    let roles: Vec<Value> = manager
        .role_names()
        .into_iter()
        .map(|(name, chain)| json!({"name": name, "chain": chain}))
        .collect();
    json!({
        "schema": 1,
        "name": "cogitator",
        "version": env!("CARGO_PKG_VERSION"),
        "gateway": gateway,
        "openai_base": format!("{gateway}/v1"),
        "health": format!("{gateway}/health"),
        "busy_probe": format!("{gateway}/v1/cogitator/load?model={{model}}"),
        "auth": {"type": "bearer", "header": "Authorization", "scheme": "Bearer"},
        "models": models,
        "roles": roles,
    })
}

pub fn write(data_dir: &Path, doc: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let target = path(data_dir);
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(doc).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, target)
}
