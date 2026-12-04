use crate::fleet::{Fleet, Peer};
use anyhow::{Context, Result, bail};
use cogitator_core::catalog::Catalog;
use cogitator_core::config::Config;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

#[derive(Clone, Debug, Deserialize)]
pub struct Engine {
    pub id: String,
    pub kind: Option<String>,
    pub memory_mb: Option<u64>,
    pub uses: Vec<String>,
    #[serde(default)]
    pub backups: Vec<String>,
}

pub struct LocalEngine {
    pub engine: Engine,
    pub cpu_only: bool,
}

#[derive(Deserialize)]
pub struct PeerCatalog {
    #[serde(skip)]
    pub name: String,
    pub engines: Vec<Engine>,
    #[serde(default)]
    pub ledger: Option<Budget>,
}

#[derive(Deserialize)]
pub struct Budget {
    pub budget_mb: u64,
}

impl PeerCatalog {
    fn missing_memory_cost(&self) -> bool {
        self.engines.iter().any(|e| e.memory_mb.is_none())
    }

    fn checked_budget(&self) -> Option<u64> {
        self.ledger.as_ref().filter(|_| !self.missing_memory_cost()).map(|b| b.budget_mb)
    }
}

#[derive(Deserialize)]
struct Capabilities {
    models: Vec<ReducedModel>,
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ReducedModel>,
}

#[derive(Deserialize)]
struct ReducedModel {
    id: String,
    kind: Option<String>,
    memory_mb: Option<u64>,
    #[serde(default)]
    role: bool,
}

impl From<Vec<ReducedModel>> for PeerCatalog {
    fn from(models: Vec<ReducedModel>) -> Self {
        // A kind alone does not establish that a peer model serves a declared use.
        let engines = models
            .into_iter()
            .filter(|m| !m.role && !m.id.contains('@') && !m.id.trim().is_empty())
            .map(|m| Engine { id: m.id, kind: m.kind, memory_mb: m.memory_mb, uses: Vec::new(), backups: Vec::new() })
            .collect();
        Self { name: String::new(), engines, ledger: None }
    }
}

enum Detail {
    Full,
    Capabilities,
    Models,
}

async fn read_peer(fleet: &Fleet, peer: &Peer) -> Result<(PeerCatalog, Detail), String> {
    match fleet.read_preferred::<Value>(peer, "/api/v1/catalog").await {
        Ok((_, mut doc)) => {
            if doc.is_object() && doc["ledger"]["budget_mb"].as_u64().is_none() {
                doc["ledger"] = fleet
                    .read_preferred::<Value>(peer, "/api/v1/ledger")
                    .await
                    .ok()
                    .and_then(|(_, ledger)| ledger["budget_mb"].as_u64())
                    .map(|budget_mb| serde_json::json!({"budget_mb": budget_mb}))
                    .unwrap_or(Value::Null);
            }
            serde_json::from_value(doc).map(|catalog| (catalog, Detail::Full)).map_err(|_| "unreadable catalog fields".to_string())
        }
        Err(failure) if failure.denied => {
            if let Ok((_, doc)) = fleet.read_preferred::<Capabilities>(peer, "/v1/cogitator/capabilities").await {
                return Ok((doc.models.into(), Detail::Capabilities));
            }
            fleet
                .read_preferred::<ModelList>(peer, "/v1/models")
                .await
                .map(|(_, doc)| (doc.data.into(), Detail::Models))
                .map_err(|_| "catalog access denied, no readable capabilities or model list".to_string())
        }
        Err(failure) => Err(failure.reason),
    }
}

#[derive(Debug)]
pub struct Entry {
    pub model: String,
    pub peer: String,
    pub reason: String,
}

#[derive(Debug)]
pub struct Suggestion {
    pub id: String,
    pub entries: Vec<Entry>,
    pub none: Option<String>,
}

impl Suggestion {
    pub fn line(&self) -> String {
        let entries = self.entries.iter().map(|e| toml::Value::String(format!("{}@{}", e.model, e.peer))).collect();
        format!("backups = {}", toml::Value::Array(entries))
    }
}

pub fn rank(local: &[LocalEngine], peers: &[PeerCatalog], max: usize) -> Vec<Suggestion> {
    let mut out = Vec::new();
    for local in local {
        let e = &local.engine;
        if !e.backups.is_empty() {
            continue;
        }
        let mut candidates = Vec::new();
        for peer in peers {
            let budget = peer.checked_budget();
            for candidate in &peer.engines {
                if candidate.id.trim().is_empty() || candidate.id.contains('@') {
                    continue;
                }
                if candidate.memory_mb.zip(budget).is_some_and(|(cost, budget)| cost > budget) {
                    continue;
                }
                let same = candidate.id == e.id;
                let shared = candidate.uses.iter().find(|u| e.uses.contains(u));
                if same || (candidate.kind.is_some() && candidate.kind == e.kind && shared.is_some()) {
                    candidates.push((peer, candidate, same, shared, budget.is_some()));
                }
            }
        }
        // Zero-memory CPU-only embedders need a usable same-id twin before any backup is proposed.
        let cpu_embed = e.memory_mb == Some(0) && local.cpu_only && e.kind.as_deref() == Some("embedding");
        let none = if max == 0 {
            Some("maximum is 0".to_string())
        } else if cpu_embed && !candidates.iter().any(|c| c.2) {
            Some("zero-memory CPU-only embedder has no usable same-id twin".to_string())
        } else if peers.is_empty() {
            Some("no readable peers".to_string())
        } else if candidates.is_empty() {
            Some("no same-id or same-kind model with a shared use fits the reported budgets".to_string())
        } else {
            None
        };
        let mut entries = Vec::new();
        if none.is_none() {
            candidates.sort_by_key(|(peer, c, same, _, _)| {
                let memory = c.memory_mb.zip(e.memory_mb).filter(|_| !same).map(|(cost, local)| (cost.abs_diff(local), cost > local));
                (!same, memory.is_none(), memory, &peer.name, &c.id)
            });
            let mut selected = HashSet::new();
            for (peer, c, same, shared, capacity_checked) in candidates {
                if !selected.insert(&peer.name) {
                    continue;
                }
                let mut reason = if same {
                    "same model".to_string()
                } else {
                    let kind = c.kind.as_deref().unwrap();
                    let shared = shared.unwrap();
                    let mut reason = format!("different model, same kind {kind}, shared use {shared}");
                    if let Some((cost, local)) = c.memory_mb.zip(e.memory_mb) {
                        reason.push_str(&format!(", memory {cost} MB versus {local} MB (distance {} MB)", cost.abs_diff(local)));
                    } else {
                        reason.push_str(", memory cost unavailable");
                    }
                    reason
                };
                if !capacity_checked {
                    reason.push_str("; capacity unchecked");
                }
                entries.push(Entry { model: c.id.clone(), peer: peer.name.clone(), reason });
                if entries.len() == max.min(2) {
                    break;
                }
            }
        }
        out.push(Suggestion { id: e.id.clone(), entries, none });
    }
    out
}

#[derive(Deserialize)]
struct Positions {
    #[serde(default)]
    engines: Vec<EnginePosition>,
}

#[derive(Deserialize)]
struct EnginePosition {
    id: toml::Spanned<String>,
    backups: Option<toml::Spanned<Vec<String>>>,
}

fn assignment_line(text: &str, span: std::ops::Range<usize>, key: &str) -> Result<(usize, usize)> {
    let start = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[span.end..].find('\n').map_or(text.len(), |at| span.end + at + 1);
    let prefix = &text[start..span.start];
    let probe: toml::Table = toml::from_str(&format!("{prefix}\"probe\""))
        .map_err(|_| anyhow::anyhow!("{key} must have its own assignment line"))?;
    let tail = text[span.end..end].trim();
    if probe.len() != 1 || !probe.contains_key(key) || (!tail.is_empty() && !tail.starts_with('#')) {
        bail!("{key} must have its own assignment line");
    }
    Ok((start, end))
}

pub fn edit_text(text: &str, suggestions: &[Suggestion]) -> Result<String> {
    let positions: Positions = toml::from_str(text).map_err(|_| anyhow::anyhow!("cannot locate engine assignments in config"))?;
    let mut edits = Vec::new();
    for suggestion in suggestions.iter().filter(|s| !s.entries.is_empty()) {
        let position = positions.engines.iter().find(|e| e.id.get_ref() == &suggestion.id)
            .context("a proposed engine has no explicit [[engines]] entry")?;
        let (start, end) = assignment_line(text, position.id.span(), "id")?;
        let newline = if text[start..end].ends_with("\r\n") { "\r\n" } else if text[start..end].ends_with('\n') { "\n" } else if text.contains("\r\n") { "\r\n" } else { "\n" };
        let indent: String = text[start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let leading = if end == text.len() && !text.ends_with('\n') { newline } else { "" };
        edits.push((end..end, format!("{leading}{indent}{}{newline}", suggestion.line())));
        if let Some(backups) = &position.backups {
            if !backups.get_ref().is_empty() {
                bail!("an engine already has backups; no config was written");
            }
            let (start, _) = assignment_line(text, backups.span(), "backups")?;
            // Removing only the empty assignment and brackets retains comments inside multiline lists.
            edits.push((start..backups.span().start + 1, String::new()));
            edits.push((backups.span().end - 1..backups.span().end, String::new()));
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut result = text.to_string();
    for (range, replacement) in edits {
        result.replace_range(range, &replacement);
    }
    Ok(result)
}

pub fn write_config(path: &Path, original: &str, suggestions: &[Suggestion]) -> Result<()> {
    let next = edit_text(original, suggestions)?;
    if next == original {
        return Ok(());
    }
    if std::fs::read(path)? != original.as_bytes() {
        bail!("config changed during suggestion; no config was written");
    }
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".pre-suggest");
    let backup = std::path::PathBuf::from(backup);
    if backup.exists() {
        bail!("the .pre-suggest copy already exists; no config was written");
    }
    std::fs::copy(path, &backup).context("cannot copy config to .pre-suggest")?;
    let result = std::fs::write(path, next).map_err(anyhow::Error::from).and_then(|_| {
        Config::load(path).map(|_| ()).map_err(|_| anyhow::anyhow!("the edited config did not validate"))
    });
    if result.is_err() {
        std::fs::copy(&backup, path).context("config edit failed and restoring .pre-suggest failed")?;
        bail!("config edit or validation failed; restored the .pre-suggest copy");
    }
    Ok(())
}

pub async fn run(path: &Path, cfg: &Config, write: bool, max: usize) -> Result<()> {
    let original = std::fs::read_to_string(path)?;
    // Generated media engines have no id assignment to edit, so only explicit engines participate.
    let declared: Config = toml::from_str(&original).map_err(|_| anyhow::anyhow!("cannot read declared engines"))?;
    let catalog = Catalog::for_data(&cfg.data_dir);
    let engines: Vec<_> = declared.engines.iter().map(|e| crate::capabilities::CatalogEngine {
        id: e.id.clone(), state: "configured".into(), memory_mb: e.memory_mb,
        command: e.command.to_string_lossy().into_owned(), args: e.args.clone(), uses: e.uses.clone(),
        backups: e.backups.clone(), strengths: e.strengths.clone(), limits: e.limits.clone(),
    }).collect();
    let doc = crate::capabilities::engine_catalog("local", &engines, &[], &catalog);
    let local: PeerCatalog = serde_json::from_value(doc)?;
    let local: Vec<_> = local.engines.into_iter().zip(&declared.engines).map(|(engine, e)| LocalEngine { engine, cpu_only: e.cpu_only() }).collect();
    let mut peers = Vec::new();
    let fleet = Fleet::solo(cfg.name.as_deref().unwrap_or("cogitator"));
    for p in &cfg.peers {
        let name = &p.name;
        let result = match Fleet::configured_peer(p) {
            Ok(peer) => read_peer(&fleet, &peer).await,
            Err(why) => Err(why),
        };
        match result {
            Ok((mut catalog, detail)) => {
                let mut note = match detail {
                    Detail::Full => "full detail (catalog)",
                    Detail::Capabilities => "reduced detail (catalog access denied, using capabilities). Declared uses unavailable. Same model only",
                    Detail::Models => "reduced detail (catalog access denied, using model list). Kinds and uses unavailable. Same model only",
                }
                .to_string();
                if catalog.missing_memory_cost() {
                    note.push_str(". Memory cost unavailable");
                }
                if catalog.ledger.is_none() {
                    note.push_str(". Memory budget unavailable");
                }
                if catalog.checked_budget().is_none() {
                    note.push_str(". Capacity unchecked");
                }
                println!("peer {name:?}: {note}");
                catalog.name = name.clone();
                peers.push(catalog);
            }
            Err(why) => println!("peer {name:?}: unavailable ({why})"),
        }
    }
    let suggestions = rank(&local, &peers, max);
    for suggestion in &suggestions {
        println!("engine {:?}:", suggestion.id);
        if let Some(why) = &suggestion.none {
            println!("  no suggestion: {why}");
        } else {
            println!("{}", suggestion.line());
            for entry in &suggestion.entries {
                println!("  {:?}: {}", format!("{}@{}", entry.model, entry.peer), entry.reason);
            }
        }
    }
    let suggested = suggestions.iter().filter(|s| !s.entries.is_empty()).count();
    println!("summary: {suggested} engine(s) with suggestions, {} with none, {} skipped with existing backups", suggestions.len() - suggested, local.len() - suggestions.len());
    if write && suggested > 0 {
        write_config(path, &original, &suggestions)?;
        println!("wrote {suggested} backup line(s); config validated; original saved as .pre-suggest");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(id: &str, kind: &str, memory_mb: u64, uses: &[&str]) -> Engine {
        Engine { id: id.into(), kind: Some(kind.into()), memory_mb: Some(memory_mb), uses: uses.iter().map(|u| u.to_string()).collect(), backups: Vec::new() }
    }

    fn local(id: &str, memory_mb: u64) -> LocalEngine {
        LocalEngine { engine: engine(id, "text", memory_mb, &["chat"]), cpu_only: false }
    }

    fn peer(name: &str, engines: Vec<Engine>) -> PeerCatalog {
        PeerCatalog { name: name.into(), engines, ledger: None }
    }

    fn chat(id: &str, memory_mb: u64) -> Engine {
        engine(id, "text", memory_mb, &["chat"])
    }

    #[test]
    fn exact_twins_precede_alternatives_and_sort_by_peer() {
        let peers = [peer("z", vec![chat("model", 8000)]), peer("a", vec![chat("model", 1)]), peer("first", vec![chat("other", 100)])];
        let result = rank(&[local("model", 100)], &peers, 2);
        assert_eq!(result[0].entries.iter().map(|e| e.peer.as_str()).collect::<Vec<_>>(), ["a", "z"]);
        assert!(result[0].entries.iter().all(|e| e.reason == "same model; capacity unchecked"));
    }

    #[test]
    fn alternatives_need_both_kind_and_a_shared_use() {
        let peers = [peer("p", vec![engine("wrong-kind", "vision", 100, &["chat"]), engine("wrong-use", "text", 100, &["code"]), engine("match", "text", 200, &["code", "chat"])])];
        let result = rank(&[local("model", 100)], &peers, 2);
        assert_eq!(result[0].entries.len(), 1);
        assert_eq!(result[0].entries[0].model, "match");
        assert!(result[0].entries[0].reason.contains("shared use chat"));
    }

    #[test]
    fn memory_distance_wins_then_the_smaller_model_then_peer_and_model_names() {
        let peers = [peer("z", vec![chat("near-large", 110)]), peer("b", vec![chat("small", 90)]), peer("a", vec![chat("z", 90), chat("a", 90)]), peer("far", vec![chat("far", 20)])];
        let result = rank(&[local("model", 100)], &peers, 2);
        assert_eq!(result[0].entries.iter().map(|e| (e.model.as_str(), e.peer.as_str())).collect::<Vec<_>>(), [("a", "a"), ("small", "b")]);
        let result = rank(&[local("model", 108)], &peers, 1);
        assert_eq!(result[0].entries[0].model, "near-large");
    }

    #[test]
    fn a_peer_gets_one_slot_even_when_it_has_a_twin_and_alternatives() {
        let peers = [peer("a", vec![chat("model", 100), chat("smaller", 99)]), peer("b", vec![chat("other", 80)])];
        let result = rank(&[local("model", 100)], &peers, 2);
        assert_eq!(result[0].entries.iter().map(|e| e.peer.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn the_requested_maximum_and_hard_cap_apply() {
        let peers = [peer("a", vec![chat("model", 100)]), peer("b", vec![chat("model", 100)]), peer("c", vec![chat("model", 100)])];
        for (max, expected) in [(0, 0), (1, 1), (2, 2), (99, 2)] {
            assert_eq!(rank(&[local("model", 100)], &peers, max)[0].entries.len(), expected);
        }
    }

    #[test]
    fn existing_backups_are_skipped_and_unavailable_peers_are_absent() {
        let mut configured = local("model", 100);
        configured.engine.backups.push("model@offline".into());
        assert!(rank(&[configured], &[peer("online", vec![chat("model", 100)])], 2).is_empty());
        let result = rank(&[local("model", 100)], &[], 2);
        assert!(result[0].entries.is_empty());
        assert_eq!(result[0].none.as_deref(), Some("no readable peers"));
    }

    #[test]
    fn no_match_has_a_reason_and_budget_filters_candidates() {
        let mut p = peer("small", vec![chat("model", 101)]);
        p.ledger = Some(Budget { budget_mb: 100 });
        let result = rank(&[local("model", 100)], &[p, peer("wrong", vec![engine("other", "speech", 1, &["transcribe"])])], 2);
        assert!(result[0].entries.is_empty());
        assert!(result[0].none.as_ref().unwrap().contains("reported budgets"));
        let result = rank(&[local("model", 100)], &[peer("unknown-budget", vec![chat("model", 9999)])], 2);
        assert_eq!(result[0].entries.len(), 1);
        assert_eq!(result[0].entries[0].reason, "same model; capacity unchecked");
    }

    #[test]
    fn budgets_allow_exact_fits_and_zero_memory_but_reject_larger_models() {
        for budget_mb in [0, 4000] {
            let mut p = peer("small", vec![chat("model", 12000), chat("fit", budget_mb)]);
            p.ledger = Some(Budget { budget_mb });
            let result = rank(&[local("model", 12000)], &[p], 2);
            assert_eq!(result[0].entries.len(), 1);
            assert_eq!(result[0].entries[0].model, "fit");
            assert!(!result[0].entries[0].reason.contains("capacity unchecked"));
        }
    }

    #[test]
    fn cpu_embedders_require_a_twin_and_forwarders_remain_candidates() {
        let mut e = LocalEngine { engine: engine("vectors", "embedding", 0, &["embed"]), cpu_only: true };
        let alternative = peer("a", vec![engine("other", "embedding", 0, &["embed"])]);
        assert!(rank(&[LocalEngine { engine: e.engine.clone(), cpu_only: true }], &[alternative], 2)[0].entries.is_empty());
        let mut twin = engine("vectors", "embedding", 0, &["embed"]);
        twin.backups.push("vectors@elsewhere".into());
        assert_eq!(rank(&[e], &[peer("p", vec![twin])], 2)[0].entries.len(), 1);
        e = LocalEngine { engine: engine("vectors", "embedding", 0, &["embed"]), cpu_only: false };
        assert_eq!(rank(&[e], &[peer("p", vec![engine("other", "embedding", 0, &["embed"])])], 2)[0].entries.len(), 1);
    }

    fn proposal(id: &str, model: &str) -> Suggestion {
        Suggestion { id: id.into(), entries: vec![Entry { model: model.into(), peer: "peer".into(), reason: "same model".into() }], none: None }
    }

    #[test]
    fn edits_preserve_lf_crlf_prefix_ids_comments_and_engine_positions() {
        for newline in ["\n", "\r\n"] {
            let original = "[[engines]]\nid = \"model-long\" # first\ncommand = \"engine\"\n# middle\n[[engines]]\nid = 'model' # last\n".replace('\n', newline);
            let suggestions = [proposal("model", "small"), proposal("model-long", "model-long")];
            let expected = original.replace(&format!("id = \"model-long\" # first{newline}"), &format!("id = \"model-long\" # first{newline}{}{newline}", suggestions[1].line()))
                .replace(&format!("id = 'model' # last{newline}"), &format!("id = 'model' # last{newline}{}{newline}", suggestions[0].line()));
            assert_eq!(edit_text(&original, &suggestions).unwrap().as_bytes(), expected.as_bytes());
        }
    }

    #[test]
    fn edits_handle_escaped_ids_no_final_newline_and_toml_quoting() {
        let original = "[[engines]]\n  id = \"model\\\"x\"";
        let suggestion = proposal("model\"x", "model\"\\x");
        let next = edit_text(original, &[suggestion]).unwrap();
        assert!(next.starts_with(original));
        let value: toml::Value = toml::from_str(&next).unwrap();
        assert_eq!(value["engines"][0]["backups"][0].as_str(), Some("model\"\\x@peer"));
        assert!(next.contains("\n  backups = "));
    }

    #[test]
    fn explicit_empty_lists_move_without_losing_trailing_comments() {
        for original in ["[[engines]]\nid = 'model'\nbackups = [] # keep\n", "[[engines]]\nbackups = [\n] # keep\nid = 'model'\n", "[[engines]]\nid = 'model'\nbackups = [ # keep\n# inside\n]\n"] {
            let next = edit_text(original, &[proposal("model", "model")]).unwrap();
            let value: toml::Value = toml::from_str(&next).unwrap();
            assert_eq!(value["engines"][0]["backups"][0].as_str(), Some("model@peer"));
            assert!(next.contains("# keep\n"));
            if original.contains("# inside") {
                assert!(next.contains("# inside\n"));
            }
            assert!(next.contains("id = 'model'\nbackups = "));
        }
    }

    #[test]
    fn text_edits_refuse_inline_engines_and_existing_nonempty_backups() {
        assert!(edit_text("engines = [{ id = 'model' }]", &[proposal("model", "model")]).is_err());
        assert!(edit_text("[[engines]]\nid = 'model'\nbackups = ['existing@peer']\n", &[proposal("model", "model")]).is_err());
    }

    fn config_text() -> String {
        "data_dir = '.'\n[[peers]]\nname = 'peer'\nurl = 'http://127.0.0.1:9'\n[[engines]]\nid = 'model'\ncommand = 'unused'\nport = 19100\nmemory_mb = 1\n".into()
    }

    #[test]
    fn writes_copy_the_original_validate_and_refuse_overwriting_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = config_text();
        std::fs::write(&path, &original).unwrap();
        write_config(&path, &original, &[proposal("model", "model")]).unwrap();
        assert_eq!(std::fs::read(dir.path().join("config.toml.pre-suggest")).unwrap(), original.as_bytes());
        assert_eq!(Config::load(&path).unwrap().engines[0].backups, ["model@peer"]);
        std::fs::write(&path, &original).unwrap();
        assert!(write_config(&path, &original, &[proposal("model", "model")]).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes());
    }

    #[test]
    fn validation_failure_restores_the_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = config_text().replace('\n', "\r\n");
        std::fs::write(&path, &original).unwrap();
        let mut suggestion = proposal("model", "model");
        suggestion.entries[0].peer = "unknown".into();
        let error = write_config(&path, &original, &[suggestion]).unwrap_err();
        assert!(error.to_string().contains("restored"));
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes());
        Config::load(&path).unwrap();
    }

    #[test]
    fn unchanged_configs_and_stale_reads_do_not_create_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = config_text();
        std::fs::write(&path, &original).unwrap();
        write_config(&path, &original, &[]).unwrap();
        assert!(!dir.path().join("config.toml.pre-suggest").exists());
        std::fs::write(&path, format!("{original}# changed\n")).unwrap();
        assert!(write_config(&path, &original, &[proposal("model", "model")]).is_err());
        assert!(!dir.path().join("config.toml.pre-suggest").exists());
    }

    #[test]
    fn catalogs_accept_current_budgetless_and_optional_ledger_shapes() {
        let mut doc = json!({"engines": [{"id": "m", "kind": "text", "memory_mb": 100, "uses": ["chat"]}]});
        assert!(serde_json::from_value::<PeerCatalog>(doc.clone()).unwrap().ledger.is_none());
        doc["ledger"] = json!({"budget_mb": 100});
        assert_eq!(serde_json::from_value::<PeerCatalog>(doc).unwrap().ledger.unwrap().budget_mb, 100);
    }
}
