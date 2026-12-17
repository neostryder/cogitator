//! Turns an installed catalog model into an engine recipe, from the owner's `[register.<kind>]` template.

use crate::installer::ModelRecord;
use cogitator_core::catalog::CatalogModel;
use cogitator_core::config::{EngineConfig, RegisterTemplate};
use std::collections::HashMap;

/// Builds the engine for `entry` when every file of it is installed and its kind has a template.
/// The engine id is the catalog id; the port is the first free one at or above `port_base`.
pub fn engine_for(
    templates: &HashMap<String, RegisterTemplate>,
    port_base: u16,
    used_ports: &[u16],
    entry: &CatalogModel,
    records: &[ModelRecord],
) -> Option<EngineConfig> {
    let template = templates.get(&entry.kind)?;
    // The outer Option is "a file is missing"; the inner one is "the entry has no file of this role".
    let path_of = |role: &str| -> Option<Option<String>> {
        let mut found = None;
        for file in entry.files.iter().filter(|f| f.role == role) {
            let name = file.path.rsplit('/').next().unwrap_or(&file.path);
            let rec = records.iter().find(|r| r.catalog.as_deref() == Some(entry.id.as_str()) && r.name == name)?;
            if !rec.path.is_file() {
                return None;
            }
            found = Some(rec.path.to_string_lossy().replace('\\', "/"));
        }
        Some(found)
    };
    let model = path_of("model")??;
    let mmproj = path_of("mmproj")?;
    let mut args = Vec::new();
    for a in &template.args {
        if a == "${MMPROJ_ARGS}" {
            if let Some(m) = &mmproj {
                args.push("--mmproj".to_string());
                args.push(m.clone());
            }
        } else {
            args.push(a.replace("${MODEL}", &model));
        }
    }
    let port = (port_base..=u16::MAX).find(|p| !used_ports.contains(p))?;
    Some(EngineConfig {
        id: entry.id.clone(),
        command: template.command.clone(),
        args,
        port,
        memory_mb: entry.memory_mb,
        priority: template.priority,
        idle_ttl_secs: template.idle_ttl_secs,
        health_path: template.health_path.clone(),
        startup_timeout_secs: template.startup_timeout_secs,
        cwd: None,
        env: Default::default(),
        env_files: Vec::new(),
        resident: false,
        pinned: false,
        warm: false,
        serves: Vec::new(),
        backups: Vec::new(),
        upstream_model: None,
        passthrough: false,
        elastic: false,
        stays_up: false,
        status_path: None,
        stuck_busy_secs: None,
        body_defaults: Default::default(),
        rejects: Vec::new(),
        uses: Vec::new(),
        strengths: None,
        limits: None,
        gated: template.gated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cogitator_core::catalog::Catalog;

    fn template() -> HashMap<String, RegisterTemplate> {
        let t = RegisterTemplate {
            command: "llama-server".into(),
            args: vec!["-m".into(), "${MODEL}".into(), "${MMPROJ_ARGS}".into(), "--port".into(), "${PORT}".into()],
            priority: 1,
            idle_ttl_secs: 600,
            health_path: "/health".into(),
            startup_timeout_secs: 120,
            gated: false,
        };
        [("vision".to_string(), t.clone()), ("text".to_string(), t)].into()
    }

    fn records(entry: &CatalogModel, dir: &std::path::Path) -> Vec<ModelRecord> {
        entry
            .files
            .iter()
            .map(|f| {
                let path = dir.join(&f.path);
                std::fs::write(&path, b"x").unwrap();
                ModelRecord {
                    name: f.path.clone(),
                    source: entry.source.clone(),
                    revision: None,
                    sha256: f.sha256.clone(),
                    size: 1,
                    trust: crate::installer::Trust::Pinned,
                    path,
                    catalog: Some(entry.id.clone()),
                }
            })
            .collect()
    }

    #[test]
    fn a_projector_is_passed_only_when_the_entry_has_one() {
        let dir = std::env::temp_dir().join(format!("cog-reg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let catalog = Catalog::bundled();
        let e4b = catalog.get("gemma-4-e4b-it-qat").unwrap();
        let mut e4b_kind = e4b.clone();
        e4b_kind.kind = "vision".into();
        let cfg = engine_for(&template(), 18200, &[], &e4b_kind, &records(e4b, &dir)).unwrap();
        assert!(cfg.args.windows(2).any(|w| w[0] == "--mmproj" && w[1].ends_with("mmproj-BF16.gguf")));
        assert!(cfg.args.iter().any(|a| a.ends_with("UD-Q4_K_XL.gguf")));
        assert_eq!((cfg.id.as_str(), cfg.memory_mb), ("gemma-4-e4b-it-qat", 6500));

        let twelve = catalog.get("gemma-4-12b-uncensored").unwrap();
        let cfg = engine_for(&template(), 18200, &[18200, 18201], twelve, &records(twelve, &dir)).unwrap();
        assert!(!cfg.args.iter().any(|a| a == "--mmproj" || a == "${MMPROJ_ARGS}"));
        assert_eq!(cfg.port, 18202, "used ports are skipped");
    }

    #[test]
    fn nothing_is_registered_without_a_template_or_a_file_on_disk() {
        let dir = std::env::temp_dir().join(format!("cog-reg2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let catalog = Catalog::bundled();
        let nomic = catalog.get("nomic-embed-text-v1.5").unwrap();
        let recs = records(nomic, &dir);
        assert!(engine_for(&template(), 18200, &[], nomic, &recs).is_none(), "no template for embeddings");
        let twelve = catalog.get("gemma-4-12b-uncensored").unwrap();
        let mut gone = records(twelve, &dir);
        std::fs::remove_file(&gone[0].path).unwrap();
        assert!(engine_for(&template(), 18200, &[], twelve, &gone).is_none(), "the weights are missing");
        gone.clear();
        assert!(engine_for(&template(), 18200, &[], twelve, &gone).is_none(), "no record at all");
    }
}
