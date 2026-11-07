//! The capabilities document: for every model this machine serves, what it takes in, what it gives back, and which
//! settings a client may offer, with the plain-language tooltip for each. A chat front end (Augur's, Open WebUI, anything)
//! renders its controls from this document instead of hard-coding them per model, and it uses the same shape for hosted
//! models, so a person sees one settings panel whatever answers.

use cogitator_core::catalog::{Catalog, CatalogModel};
use serde_json::{Value, json};

/// Version of the document's shape. A client that does not know the version shows only the model list.
pub const SCHEMA: u32 = 1;

/// What the engine config tells us about a model when the catalog does not know it.
pub struct EngineFacts<'a> {
    pub command: &'a str,
    pub args: &'a [String],
}

/// The kind of a model: the catalog's word for it when the model is pinned there, otherwise a read of how it is launched.
pub fn kind_of(catalog_kind: Option<&str>, facts: Option<&EngineFacts>) -> &'static str {
    match catalog_kind {
        Some("text") => return "text",
        Some("vision") => return "vision",
        Some("speech") => return "speech",
        Some("embedding") => return "embedding",
        _ => {}
    }
    let Some(f) = facts else { return "text" };
    let has = |flag: &str| f.args.iter().any(|a| a == flag);
    let cmd = f.command.to_lowercase();
    if has("--embedding") || has("--embeddings") {
        "embedding"
    } else if cmd.contains("transcribe") || cmd.contains("whisper") || cmd.contains("asr") {
        "speech"
    } else if has("--mmproj") {
        "vision"
    } else {
        "text"
    }
}

/// The context window an engine was launched with (`-c` or `--ctx-size`), when it is set.
pub fn context_tokens(args: &[String]) -> Option<u64> {
    args.windows(2).find(|w| w[0] == "-c" || w[0] == "--ctx-size").and_then(|w| w[1].parse().ok())
}

fn setting(key: &str, label: &str, ty: &str, default: Value, advanced: bool, tooltip: &str) -> Value {
    json!({"key": key, "label": label, "type": ty, "default": default, "advanced": advanced, "tooltip": tooltip})
}

fn ranged(mut s: Value, min: f64, max: f64, step: f64) -> Value {
    s["min"] = json!(min);
    s["max"] = json!(max);
    s["step"] = json!(step);
    s
}

/// The settings a chat model takes, as OpenAI-style request fields (the key is the field name unless `via` says otherwise).
/// The wording is for someone who has never tuned a model: what the control does, and what moving it feels like.
pub fn text_settings(context: Option<u64>) -> Vec<Value> {
    let mut max_tokens = setting("max_tokens", "Reply length limit", "integer", Value::Null, false,
        "The most words-and-pieces (tokens) the model may write in one reply. Empty means it writes until it is done. Lower it to keep answers short and fast.");
    max_tokens["min"] = json!(1);
    if let Some(c) = context {
        max_tokens["max"] = json!(c);
    }
    let mut thinking = setting("thinking", "Think before answering", "boolean", json!(false), false,
        "Lets the model reason silently first. Answers to hard questions get better and slower; casual chat gains nothing. Models without a thinking mode ignore it.");
    thinking["via"] = json!("chat_template_kwargs.enable_thinking");
    let mut system = setting("system", "System prompt", "text", json!(""), false,
        "Standing instructions the model follows for the whole conversation, such as a role, a tone, or rules about format. It is sent before your first message.");
    system["via"] = json!("messages[system]");
    let mut stop = setting("stop", "Stop phrases", "text_list", json!([]), true,
        "The model stops the moment it would write any of these. Useful when you want it to end at a marker, such as a blank line or the word END.");
    stop["max_items"] = json!(4);
    vec![
        system,
        ranged(setting("temperature", "Creativity (temperature)", "number", json!(0.8), false,
            "How adventurous the wording is. Low (0 to 0.3) is steady and repeatable, good for facts and code. High (1 and up) is varied and surprising, good for stories and brainstorming, and more likely to wander."), 0.0, 2.0, 0.05),
        ranged(setting("top_p", "Word pool (top P)", "number", json!(0.95), false,
            "Keeps only the most likely next words that together add up to this share of the odds. Lower means safer, plainer choices; 1 allows everything. Change this or temperature, not both."), 0.0, 1.0, 0.01),
        max_tokens,
        thinking,
        ranged(setting("top_k", "Top K", "integer", json!(40), true,
            "Considers only this many of the likeliest next words at each step. Small numbers make the writing more predictable; 0 turns the limit off."), 0.0, 200.0, 1.0),
        ranged(setting("min_p", "Minimum probability (min P)", "number", json!(0.05), true,
            "Drops any next word less than this fraction as likely as the best one. A gentler way to cut off nonsense than top P, and it works well at high temperature."), 0.0, 1.0, 0.01),
        ranged(setting("repeat_penalty", "Repeat penalty", "number", json!(1.0), true,
            "Discourages reusing words the model already wrote. 1 is off. A little above 1 (1.05 to 1.15) stops loops; too high makes the writing stilted."), 0.8, 2.0, 0.01),
        ranged(setting("presence_penalty", "Presence penalty", "number", json!(0.0), true,
            "Nudges the model toward new topics: any word already used once is a little less likely. Positive values widen the subject matter."), -2.0, 2.0, 0.1),
        ranged(setting("frequency_penalty", "Frequency penalty", "number", json!(0.0), true,
            "Reduces a word's chance more the more often it has already appeared. Positive values cut repetition without changing the topic."), -2.0, 2.0, 0.1),
        {
            let mut seed = setting("seed", "Seed", "integer", Value::Null, true,
                "A number that makes a reply repeatable: the same seed, prompt and settings give the same answer. Empty picks a fresh one every time.");
            seed["min"] = json!(0);
            seed
        },
        stop,
    ]
}

/// A model that only turns text into numbers takes no settings.
pub fn embedding_settings() -> Vec<Value> {
    Vec::new()
}

/// Speech to text.
pub fn speech_settings() -> Vec<Value> {
    vec![setting("language", "Spoken language", "text", Value::Null, false,
        "The language in the recording, as a short code such as en or de. Empty lets the model work it out; naming it helps with short or noisy clips.")]
}

fn modalities(kind: &str) -> Value {
    match kind {
        "vision" => json!({"input": ["text", "image"], "output": ["text"]}),
        "speech" => json!({"input": ["audio"], "output": ["text"]}),
        "embedding" => json!({"input": ["text"], "output": ["vector"]}),
        _ => json!({"input": ["text"], "output": ["text"]}),
    }
}

fn endpoint(kind: &str) -> &'static str {
    match kind {
        "speech" => "/v1/audio/transcriptions",
        "embedding" => "/v1/embeddings",
        _ => "/v1/chat/completions",
    }
}

/// One served model, as the manager knows it.
pub struct Served {
    pub id: String,
    pub state: String,
    pub memory_mb: u64,
    pub command: String,
    pub args: Vec<String>,
}

/// The media tasks this build can do, each with its settings and the advice a model of that task needs to be prompted well.
pub fn media_tasks() -> Vec<Value> {
    let mut seed = setting("seed", "Seed", "integer", Value::Null, true, "A number that makes a picture repeatable: the same seed and prompt give the same image. Empty picks a new one each time.");
    seed["min"] = json!(0);
    vec![json!({
        "task": "create",
        "title": "Make an image from a description",
        "model": "FLUX.2 Klein 4B",
        "modalities": {"input": ["text"], "output": ["image"]},
        "settings": [
            ranged(setting("width", "Width", "integer", json!(1024), false, "Picture width in pixels. Must be a multiple of 16 from 256 to 2048. Bigger takes longer and uses more memory."), 256.0, 2048.0, 16.0),
            ranged(setting("height", "Height", "integer", json!(1024), false, "Picture height in pixels. Same limits as width. Pick wide for scenes, tall for portraits."), 256.0, 2048.0, 16.0),
            ranged(setting("steps", "Steps", "integer", json!(4), true, "How many refinement passes. This model is built for about 4; more rarely helps and costs time."), 1.0, 50.0, 1.0),
            seed,
        ],
        "prompting": "Describe the picture in plain sentences: the subject first, then the setting, light, style and camera. There is no negative prompt, so say what you want, not what to avoid. Keep to one idea per image; ask for text inside the picture only in short quoted phrases. To change a result, keep the seed and edit the wording.",
        "endpoint": "/api/v1/media/jobs",
    })]
}

/// What identifies the vectors an embedding model makes, so a caller can tell two vector spaces apart: the exact weights
/// (source, pinned revision and file hash), the vector length, and the text put before a query and before a document.
/// Two vectors are comparable only when every part matches. A model with no catalog entry reports only its id.
pub fn embedding_fingerprint(id: &str, entry: Option<&CatalogModel>) -> Value {
    let Some(c) = entry else {
        return json!({"model": id, "revision": null, "sha256": null, "dimension": null, "query_prefix": "", "document_prefix": ""});
    };
    let weights = c.files.iter().find(|f| f.role == "model");
    json!({
        "model": c.id,
        "source": c.source,
        "revision": c.revision,
        "sha256": weights.map(|f| f.sha256.as_str()),
        "dimension": c.dimension,
        "query_prefix": c.query_prefix,
        "document_prefix": c.document_prefix,
    })
}

/// What a kind of model is for when its engine declares no `uses`.
pub fn default_uses(kind: &str) -> &'static [&'static str] {
    match kind {
        "embedding" => &["embed"],
        "speech" => &["transcribe"],
        "vision" => &["describe", "chat"],
        _ => &["chat"],
    }
}

/// What one engine reports to `/api/v1/catalog`.
pub struct CatalogEngine {
    pub id: String,
    pub state: String,
    pub memory_mb: u64,
    pub command: String,
    pub args: Vec<String>,
    pub uses: Vec<String>,
    pub backups: Vec<String>,
    pub strengths: Option<String>,
    pub limits: Option<String>,
}

/// The catalog document for a tool that picks a model for a task: every engine on this machine with what it is for (the
/// engine's own `uses`, or the default for its kind), and every role with its chain and whether it refuses a later member.
pub fn engine_catalog(node: &str, engines: &[CatalogEngine], roles: &[(String, Vec<String>, bool)], catalog: &Catalog) -> Value {
    let engines: Vec<Value> = engines
        .iter()
        .map(|e| {
            let entry = catalog.models.iter().find(|c| c.id == e.id);
            let facts = EngineFacts { command: &e.command, args: &e.args };
            let mut kind = kind_of(entry.map(|c| c.kind.as_str()), Some(&facts));
            if kind == "text" && entry.is_some_and(|c| c.files.iter().any(|f| f.role == "mmproj")) {
                kind = "vision";
            }
            let declared = !e.uses.is_empty();
            let uses: Vec<String> = if declared { e.uses.clone() } else { default_uses(kind).iter().map(|u| u.to_string()).collect() };
            json!({
                "id": e.id,
                "title": entry.map(|c| c.title.as_str()).unwrap_or(e.id.as_str()),
                "kind": kind,
                "state": e.state,
                "memory_mb": e.memory_mb,
                "context_tokens": context_tokens(&e.args),
                "uses": uses,
                "uses_declared": declared,
                "backups": e.backups,
                "strengths": e.strengths,
                "limits": e.limits,
            })
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "node": node,
        "engines": engines,
        "roles": roles.iter().map(|(name, chain, refuses)| json!({"id": name, "chain": chain, "refuses_degrade": refuses})).collect::<Vec<_>>(),
    })
}

/// Builds the whole document.
pub fn build(node: &str, served: &[Served], roles: &[(String, Vec<String>)], catalog: &Catalog) -> Value {
    let models: Vec<Value> = served
        .iter()
        .map(|m| {
            let entry = catalog.models.iter().find(|c| c.id == m.id);
            let facts = EngineFacts { command: &m.command, args: &m.args };
            let mut kind = kind_of(entry.map(|c| c.kind.as_str()), Some(&facts));
            // A catalog entry that ships a vision projector reads images whatever its listed kind.
            if kind == "text" && entry.is_some_and(|c| c.files.iter().any(|f| f.role == "mmproj")) {
                kind = "vision";
            }
            let context = context_tokens(&m.args);
            let settings = match kind {
                "embedding" => embedding_settings(),
                "speech" => speech_settings(),
                _ => text_settings(context),
            };
            let mut doc = json!({
                "id": m.id,
                "title": entry.map(|c| c.title.as_str()).unwrap_or(m.id.as_str()),
                "kind": kind,
                "license": entry.map(|c| c.license.as_str()),
                "state": m.state,
                "memory_mb": m.memory_mb,
                "context_tokens": context,
                "modalities": modalities(kind),
                "endpoint": endpoint(kind),
                "settings": settings,
            });
            if kind == "embedding" {
                doc["fingerprint"] = embedding_fingerprint(&m.id, entry);
            }
            doc
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "node": node,
        "models": models,
        "roles": roles.iter().map(|(name, chain)| json!({"id": name, "chain": chain})).collect::<Vec<_>>(),
        "media": media_tasks(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_catalog_kind_wins_and_launch_flags_fill_in_for_models_it_does_not_know() {
        assert_eq!(kind_of(Some("speech"), None), "speech");
        let embed = args(&["-m", "x.gguf", "--embeddings"]);
        assert_eq!(kind_of(None, Some(&EngineFacts { command: "llama-server", args: &embed })), "embedding");
        let vis = args(&["-m", "x.gguf", "--mmproj", "p.gguf"]);
        assert_eq!(kind_of(None, Some(&EngineFacts { command: "llama-server", args: &vis })), "vision");
        assert_eq!(kind_of(None, Some(&EngineFacts { command: "/usr/local/bin/cogitator-asr", args: &[] })), "speech");
        assert_eq!(kind_of(None, None), "text");
    }

    #[test]
    fn a_text_entry_with_a_projector_file_counts_as_vision() {
        use cogitator_core::catalog::{CatalogFile, CatalogModel};
        let entry = CatalogModel { id: "g".into(), title: "G".into(), kind: "text".into(), source: "hf:o/r".into(), revision: "r".into(), license: "mit".into(), base: "b".into(), provenance: "p".into(), memory_mb: 1, origin: None, dimension: None, query_prefix: String::new(), document_prefix: String::new(), files: vec![CatalogFile { path: "p.gguf".into(), sha256: "x".into(), size: 1, role: "mmproj".into() }] };
        let served = vec![Served { id: "g".into(), state: "idle".into(), memory_mb: 1, command: "llama-server".into(), args: Vec::new() }];
        let doc = build("n", &served, &[], &Catalog { models: vec![entry] });
        assert_eq!(doc["models"][0]["kind"], "vision");
    }

    #[test]
    fn the_context_window_is_read_from_either_flag() {
        assert_eq!(context_tokens(&args(&["-c", "16384"])), Some(16384));
        assert_eq!(context_tokens(&args(&["--ctx-size", "8192", "-ngl", "99"])), Some(8192));
        assert_eq!(context_tokens(&args(&["-ngl", "99"])), None);
    }

    #[test]
    fn every_text_setting_has_a_tooltip_and_the_rare_ones_are_advanced() {
        let all = text_settings(Some(8192));
        for s in &all {
            assert!(s["tooltip"].as_str().is_some_and(|t| t.len() > 40), "{} needs a real tooltip", s["key"]);
            assert!(s["label"].as_str().is_some_and(|t| !t.is_empty()));
        }
        let advanced = |k: &str| all.iter().find(|s| s["key"] == k).unwrap()["advanced"].as_bool().unwrap();
        for plain in ["system", "temperature", "top_p", "max_tokens", "thinking"] {
            assert!(!advanced(plain), "{plain} stays in the main panel");
        }
        for rare in ["top_k", "min_p", "repeat_penalty", "presence_penalty", "frequency_penalty", "seed", "stop"] {
            assert!(advanced(rare), "{rare} goes under Advanced");
        }
        assert_eq!(all.iter().find(|s| s["key"] == "max_tokens").unwrap()["max"], json!(8192));
    }

    #[test]
    fn the_document_describes_each_model_and_the_media_tasks() {
        let catalog = Catalog { models: Vec::new() };
        let served = vec![
            Served { id: "chat".into(), state: "idle".into(), memory_mb: 6000, command: "llama-server".into(), args: args(&["-c", "4096", "--mmproj", "p"]) },
            Served { id: "nomic".into(), state: "idle".into(), memory_mb: 300, command: "llama-server".into(), args: args(&["--embeddings"]) },
        ];
        let doc = build("bazzite", &served, &[("describe".into(), vec!["chat".into()])], &catalog);
        assert_eq!(doc["schema"], json!(SCHEMA));
        assert_eq!(doc["models"][0]["kind"], "vision");
        assert_eq!(doc["models"][0]["modalities"]["input"], json!(["text", "image"]));
        assert_eq!(doc["models"][1]["settings"], json!([]));
        assert_eq!(doc["roles"][0]["chain"], json!(["chat"]));
        assert_eq!(doc["media"][0]["task"], "create");
        assert!(doc["media"][0]["prompting"].as_str().unwrap().contains("negative prompt"));
    }

    #[test]
    fn an_embedding_model_reports_what_identifies_its_vectors() {
        use cogitator_core::catalog::CatalogFile;
        let entry = CatalogModel {
            id: "nomic".into(),
            title: "Nomic".into(),
            kind: "embedding".into(),
            source: "hf:o/r".into(),
            revision: "abc".into(),
            license: "mit".into(),
            base: "b".into(),
            provenance: "p".into(),
            memory_mb: 0,
            origin: None,
            dimension: Some(768),
            query_prefix: "search_query: ".into(),
            document_prefix: "search_document: ".into(),
            files: vec![
                CatalogFile { path: "p.gguf".into(), sha256: "deadbeef".into(), size: 1, role: "model".into() },
                CatalogFile { path: "m.gguf".into(), sha256: "other".into(), size: 1, role: "mmproj".into() },
            ],
        };
        let catalog = Catalog { models: vec![entry] };
        let served = vec![
            Served { id: "nomic".into(), state: "idle".into(), memory_mb: 300, command: "llama-server".into(), args: args(&["--embeddings"]) },
            Served { id: "mystery".into(), state: "idle".into(), memory_mb: 300, command: "llama-server".into(), args: args(&["--embeddings"]) },
            Served { id: "chat".into(), state: "idle".into(), memory_mb: 6000, command: "llama-server".into(), args: args(&["-c", "4096"]) },
        ];
        let doc = build("bazzite", &served, &[], &catalog);
        let f = &doc["models"][0]["fingerprint"];
        assert_eq!((f["model"].as_str(), f["revision"].as_str(), f["sha256"].as_str(), f["dimension"].as_u64()), (Some("nomic"), Some("abc"), Some("deadbeef"), Some(768)));
        assert_eq!((f["query_prefix"].as_str(), f["document_prefix"].as_str()), (Some("search_query: "), Some("search_document: ")));
        let unknown = &doc["models"][1]["fingerprint"];
        assert_eq!((unknown["model"].as_str(), unknown["sha256"].is_null(), unknown["dimension"].is_null()), (Some("mystery"), true, true));
        assert!(doc["models"][2].get("fingerprint").is_none());
    }
}
