//! Feeds the profile pipeline from the source clients. A profile request that misses the cache fetches the model card once and submits it; the pipeline reads it when the machine is idle.

use crate::gateway::AppState;
use crate::profiles::{CardAccess, ProfileInput};
use crate::sources::ModelCard;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A request for the same id does not fetch the card again within this window, whether the last fetch worked or not.
const RETRY_AFTER: Duration = Duration::from_secs(600);

fn tried() -> &'static Mutex<HashMap<String, Instant>> {
    static TRIED: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    TRIED.get_or_init(Mutex::default)
}

/// True for the caller that should fetch the card now. The next caller within `RETRY_AFTER` gets false.
fn claim(id: &str) -> bool {
    let mut seen = tried().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    seen.retain(|_, at| now.duration_since(*at) < RETRY_AFTER);
    if seen.contains_key(id) {
        return false;
    }
    seen.insert(id.to_string(), now);
    true
}

/// The source id a profile id maps to: a bare `owner/repo` is a Hugging Face repository, and prefixed ids pass through.
pub fn card_id(id: &str) -> Option<String> {
    if id.starts_with("hf:") || id.starts_with("civitai:") {
        Some(id.to_string())
    } else if id.contains('/') && !id.contains(':') {
        Some(format!("hf:{id}"))
    } else {
        None
    }
}

fn put(map: &mut BTreeMap<String, Value>, key: &str, value: Value) {
    if !value.is_null() {
        map.insert(key.to_string(), value);
    }
}

/// The profile input for a fetched card, or None when the source could not say anything yet (a failed fetch is retried later).
pub fn input_from_card(id: &str, card: &ModelCard, max_chars: usize) -> Option<ProfileInput> {
    let access = match card.card_status.as_str() {
        "ok" | "missing" => CardAccess::Available,
        "gated" => CardAccess::Gated,
        _ => return None,
    };
    let v = &card.variant;
    let mut input = ProfileInput {
        id: id.to_string(),
        source_revision: format!("{}:{}", card.revision.as_deref().unwrap_or("none"), card.card_status),
        card_text: card.text.as_deref().unwrap_or_default().chars().take(max_chars).collect(),
        card_access: access,
        ..ProfileInput::default()
    };
    let identity = &mut input.stated.identity;
    put(identity, "name", json!(v.name));
    put(identity, "maker", json!(v.maker));
    put(identity, "base_model", json!(v.base));
    put(identity, "family", json!(v.family));
    put(identity, "kind", json!(v.kind));
    put(identity, "license", json!(v.license));
    put(identity, "gated", json!(v.gated));
    put(identity, "release_date", json!(v.created_at));
    put(identity, "last_update", json!(v.updated_at));
    if let [only] = v.formats.as_slice() {
        put(identity, "format", json!(only));
    }
    let source_ids = match id.strip_prefix("civitai:").and_then(|r| r.split_once(':')) {
        Some((model, version)) => json!({"civitai_model_id": model.parse::<u64>().ok(), "civitai_version_id": version.parse::<u64>().ok()}),
        None => json!({"hugging_face_repo": id.strip_prefix("hf:").unwrap_or(id)}),
    };
    put(identity, "source_ids", source_ids);
    let tiers: Vec<Value> = v.quant_tiers.iter().filter_map(|t| Some(json!({"precision": t.name, "size_bytes": t.size_bytes?}))).collect();
    if !tiers.is_empty() {
        put(identity, "quant_tiers", Value::Array(tiers));
    }
    put(&mut input.stated.popularity, "downloads", json!(v.downloads));
    put(&mut input.stated.popularity, "likes", json!(v.likes));
    Some(input)
}

async fn feed(state: AppState, id: String, card_id: String) {
    let Some(sources) = state.sources.clone() else { return };
    let card = match sources.model_card(&card_id).await {
        Ok(card) => card,
        Err(e) => {
            tracing::warn!("The model card for {id} could not be fetched: {e}");
            return;
        }
    };
    let Some(input) = input_from_card(&id, &card, sources.card_chars()) else {
        tracing::warn!("The model card for {id} is not available yet; it will be asked for again later.");
        return;
    };
    if let Err(e) = state.profiles.submit(input) {
        tracing::warn!("The profile input for {id} could not be saved: {e}");
    }
}

/// `GET /api/v1/media/profile?id=`: the cached profile, or 202 while the card is fetched and read.
pub async fn get_profile(State(state): State<AppState>, Query(query): Query<BTreeMap<String, String>>) -> Response {
    let Some(id) = query.get("id").filter(|id| !id.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "The variant id is required."}))).into_response();
    };
    match state.profiles.get(id) {
        Ok(Some(profile)) => Json(profile).into_response(),
        Ok(None) => {
            if let Some(source) = card_id(id).filter(|_| state.sources.is_some() && claim(id)) {
                tokio::spawn(feed(state.clone(), id.clone(), source));
            }
            (StatusCode::ACCEPTED, Json(json!({"id": id, "state": "queued"}))).into_response()
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "The profile cache could not be read."}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::{QuantTier, Variant};

    fn variant(id: &str) -> Variant {
        Variant {
            id: id.into(), source: "huggingface".into(), url: String::new(), name: "FLUX.2-klein-4B-GGUF".into(), maker: Some("unsloth".into()), base: Some("black-forest-labs/FLUX.2-klein-4B".into()),
            relation: "quantized".into(), kind: "checkpoint".into(), formats: vec!["gguf".into()],
            quant_tiers: vec![QuantTier { name: "Q4_K_M".into(), size_bytes: Some(2048) }, QuantTier { name: "Q8_0".into(), size_bytes: None }],
            downloads: Some(369_398), likes: Some(235), created_at: None, updated_at: Some("2026-01-01T00:00:00Z".into()), license: Some("apache-2.0".into()), gated: Some(false), nsfw: None,
            pipeline_tag: None, tags: Vec::new(), files: Vec::new(), requires: Vec::new(), family: Some("flux2-klein-4b".into()),
        }
    }

    fn card(status: &str, text: Option<&str>) -> ModelCard {
        ModelCard { variant: variant("hf:unsloth/FLUX.2-klein-4B-GGUF"), text: text.map(Into::into), card_status: status.into(), card_data: Value::Null, revision: Some("abc123".into()), trained_words: Vec::new(), images: Vec::new(), fetched_at: 0 }
    }

    #[test]
    fn a_bare_repo_is_a_hugging_face_id() {
        assert_eq!(card_id("unsloth/FLUX.2-klein-4B-GGUF").as_deref(), Some("hf:unsloth/FLUX.2-klein-4B-GGUF"));
        assert_eq!(card_id("hf:a/b").as_deref(), Some("hf:a/b"));
        assert_eq!(card_id("civitai:1:2").as_deref(), Some("civitai:1:2"));
        assert_eq!(card_id("FLUX.2 klein 4B"), None);
    }

    #[test]
    fn the_input_carries_stated_identity_popularity_and_known_tiers() {
        let input = input_from_card("unsloth/FLUX.2-klein-4B-GGUF", &card("ok", Some("A card.")), 100).unwrap();
        assert_eq!(input.source_revision, "abc123:ok");
        assert_eq!(input.card_text, "A card.");
        assert_eq!(input.card_access, CardAccess::Available);
        assert_eq!(input.stated.identity["maker"], json!("unsloth"));
        assert_eq!(input.stated.identity["format"], json!("gguf"));
        assert_eq!(input.stated.identity["source_ids"], json!({"hugging_face_repo": "unsloth/FLUX.2-klein-4B-GGUF"}));
        assert_eq!(input.stated.identity["quant_tiers"], json!([{"precision": "Q4_K_M", "size_bytes": 2048}]));
        assert!(!input.stated.identity.contains_key("release_date"));
        assert_eq!(input.stated.popularity["downloads"], json!(369_398));
        crate::profiles::collect(input).unwrap();
    }

    #[test]
    fn a_civitai_id_names_both_source_ids() {
        let input = input_from_card("civitai:7:9", &card("ok", Some("x")), 100).unwrap();
        assert_eq!(input.stated.identity["source_ids"], json!({"civitai_model_id": 7, "civitai_version_id": 9}));
    }

    #[test]
    fn a_missing_or_gated_card_still_yields_stated_fields_and_a_failed_fetch_waits() {
        assert_eq!(input_from_card("a/b", &card("missing", None), 100).unwrap().card_access, CardAccess::Available);
        assert_eq!(input_from_card("a/b", &card("gated", None), 100).unwrap().card_access, CardAccess::Gated);
        assert!(input_from_card("a/b", &card("error", None), 100).is_none());
    }

    #[test]
    fn long_card_text_is_cut_to_the_limit() {
        let long = "x".repeat(500);
        assert_eq!(input_from_card("a/b", &card("ok", Some(&long)), 120).unwrap().card_text.len(), 120);
    }

    #[test]
    fn only_the_first_request_in_the_window_fetches() {
        assert!(claim("feed-test/unique-id"));
        assert!(!claim("feed-test/unique-id"));
    }
}
