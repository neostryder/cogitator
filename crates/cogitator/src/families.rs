//! Which media model parts work together.
//!
//! A catalog (`data/families.json`) names each model family, the parts it needs (text encoder, VAE) and how to
//! recognize a file as one of them. From it Cogitator groups installed files into bundles, says what each bundle is
//! missing, and judges whether a LoRA fits a model. A file it cannot place is "unverified" and is never offered on its
//! own; a LoRA for another family is refused with a plain reason (D-96, D-98).

use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::modelstore::ModelEntry;

const BUILTIN: &str = include_str!("../data/families.json");

#[derive(Debug, Deserialize)]
pub struct Part {
    pub id: String,
    pub role: String,
    pub name: String,
    pub names: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Need {
    pub role: String,
    pub label: String,
    pub any_of: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Family {
    pub id: String,
    pub group: String,
    pub name: String,
    /// `tested` (run here), `documented` (from the maker's or ComfyUI's docs) or `claimed` (not checked here).
    pub status: String,
    pub names: Vec<String>,
    pub bases: Vec<String>,
    /// `None` when the parts this family needs are not known yet; an empty list means the model file is self-contained.
    pub needs: Option<Vec<Need>>,
    #[serde(default)]
    pub lora_also: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Group {
    name: String,
    bases: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Catalog {
    groups: std::collections::HashMap<String, Group>,
    pub parts: Vec<Part>,
    pub families: Vec<Family>,
}

/// What a name or base tag points at.
#[derive(Debug, PartialEq)]
pub enum Resolved<'a> {
    Family(&'a Family),
    /// Only the group is known (for example Flux.2 Klein without a size).
    Group(&'a str, &'a str),
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum Verdict {
    Fits,
    /// Cannot be told apart; never offered automatically.
    Unverified(String),
    No(String),
}

#[derive(Debug, Serialize)]
pub struct FamilyInfo {
    pub id: String,
    pub name: String,
    pub status: String,
}

#[derive(Debug, Serialize)]
pub struct PartSlot {
    pub role: String,
    pub label: String,
    /// The installed file that fills this slot, if any.
    pub file_id: Option<String>,
    pub file_name: Option<String>,
    /// What would fill it, in plain words.
    pub wanted: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct LoraFit {
    pub id: String,
    pub name: String,
    pub verdict: Verdict,
}

#[derive(Debug, Serialize)]
pub struct Bundle {
    pub model_id: String,
    pub name: String,
    pub family: Option<FamilyInfo>,
    pub parts: Vec<PartSlot>,
    /// `None` when the family's parts are not known.
    pub complete: Option<bool>,
    /// LoRAs that fit or cannot be ruled out; the ones that do not fit are only counted.
    pub loras: Vec<LoraFit>,
    pub hidden_loras: usize,
}

fn normalize(s: &str) -> String {
    s.to_ascii_lowercase().replace(['_', ' '], "-")
}

fn stem_of(file: &str) -> String {
    normalize(Path::new(file).file_stem().map_or(file, |s| s.to_str().unwrap_or(file)))
}

/// How many characters of `stem` the pattern explains, or `None` if it does not match.
fn score(stem: &str, pattern: &str) -> Option<usize> {
    let p = normalize(pattern);
    match p.strip_prefix('=') {
        Some(exact) => (stem == exact).then_some(exact.len() + 1000),
        None => stem.contains(&p).then_some(p.len()),
    }
}

/// `high` or `low` for a Wan 2.2 half, when the name says so.
fn expert(stem: &str) -> Option<&'static str> {
    if stem.contains("high-noise") {
        Some("high")
    } else if stem.contains("low-noise") {
        Some("low")
    } else {
        None
    }
}

fn is_base_model(kind: &str) -> bool {
    kind == "diffusion-model" || kind == "checkpoint"
}

impl Catalog {
    pub fn builtin() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| serde_json::from_str(BUILTIN).expect("data/families.json is valid"))
    }

    pub fn part_for(&self, kind: &str, file: &str) -> Option<&Part> {
        let stem = stem_of(file);
        self.parts.iter().filter(|p| p.role == kind).filter_map(|p| p.names.iter().filter_map(|n| score(&stem, n)).max().map(|s| (s, p))).max_by_key(|(s, _)| *s).map(|(_, p)| p)
    }

    pub fn resolve(&self, file: &str, base: Option<&str>) -> Resolved<'_> {
        let stem = stem_of(file);
        let by_name = self.families.iter().filter_map(|f| f.names.iter().filter_map(|n| score(&stem, n)).max().map(|s| (s, f))).max_by_key(|(s, _)| *s);
        if let Some((_, f)) = by_name {
            return Resolved::Family(f);
        }
        let Some(base) = base else { return Resolved::Unknown };
        let wanted = normalize(base);
        if let Some(f) = self.families.iter().find(|f| f.bases.iter().any(|b| normalize(b) == wanted)) {
            return Resolved::Family(f);
        }
        match self.groups.iter().find(|(_, g)| g.bases.iter().any(|b| normalize(b) == wanted)) {
            Some((id, g)) => Resolved::Group(id, &g.name),
            None => Resolved::Unknown,
        }
    }

    /// Whether `lora` can be used with `model`.
    pub fn lora_fit(&self, model: &ModelEntry, lora: &ModelEntry) -> Verdict {
        let Resolved::Family(m) = self.resolve(&model.file, model.base.as_deref()) else {
            return Verdict::Unverified("This model's family is not known, so a LoRA cannot be matched to it.".into());
        };
        let lora_stem = stem_of(&lora.file);
        if let (Some(a), Some(b)) = (expert(&stem_of(&model.file)), expert(&lora_stem))
            && a != b
        {
            return Verdict::No(format!("This LoRA is for the {b}-noise half of {}; this model is the {a}-noise half.", m.name));
        }
        match self.resolve(&lora.file, lora.base.as_deref()) {
            Resolved::Family(l) if l.id == m.id || m.lora_also.contains(&l.id) => Verdict::Fits,
            Resolved::Family(l) => Verdict::No(format!("This LoRA is made for {}, and this model is {}.", l.name, m.name)),
            Resolved::Group(group, name) if group == m.group => Verdict::Unverified(format!("This LoRA says {name} but not which size, so it may not fit {}.", m.name)),
            Resolved::Group(_, name) => Verdict::No(format!("This LoRA is made for {name}, and this model is {}.", m.name)),
            Resolved::Unknown => Verdict::Unverified("This LoRA does not say which model family it is for.".into()),
        }
    }

    /// Groups the installed files into bundles: each base model with the parts it has, the parts it lacks, and the
    /// LoRAs that fit it.
    pub fn bundles(&self, models: &[ModelEntry]) -> Vec<Bundle> {
        let loras: Vec<&ModelEntry> = models.iter().filter(|m| m.kind == "lora").collect();
        models
            .iter()
            .filter(|m| is_base_model(m.kind))
            .map(|m| {
                let family = match self.resolve(&m.file, m.base.as_deref()) {
                    Resolved::Family(f) => Some(f),
                    _ => None,
                };
                let mut taken: Vec<&str> = Vec::new();
                let parts: Vec<PartSlot> = family
                    .and_then(|f| f.needs.as_ref())
                    .map(|needs| {
                        needs
                            .iter()
                            .map(|need| {
                                let found = models.iter().find(|p| {
                                    p.kind == need.role
                                        && !taken.contains(&p.id.as_str())
                                        && self.part_for(p.kind, &p.file).is_some_and(|part| need.any_of.contains(&part.id))
                                });
                                if let Some(p) = found {
                                    taken.push(&p.id);
                                }
                                PartSlot {
                                    role: need.role.clone(),
                                    label: need.label.clone(),
                                    file_id: found.map(|p| p.id.clone()),
                                    file_name: found.map(|p| p.name.clone()),
                                    wanted: need.any_of.iter().filter_map(|id| self.parts.iter().find(|p| &p.id == id)).map(|p| p.name.clone()).collect(),
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let complete = family.and_then(|f| f.needs.as_ref()).map(|_| parts.iter().all(|p| p.file_id.is_some()));
                let mut fits = Vec::new();
                let mut hidden = 0;
                for l in &loras {
                    match self.lora_fit(m, l) {
                        Verdict::No(_) => hidden += 1,
                        verdict => fits.push(LoraFit { id: l.id.clone(), name: l.name.clone(), verdict }),
                    }
                }
                Bundle {
                    model_id: m.id.clone(),
                    name: m.name.clone(),
                    family: family.map(|f| FamilyInfo { id: f.id.clone(), name: f.name.clone(), status: f.status.clone() }),
                    parts,
                    complete,
                    loras: fits,
                    hidden_loras: hidden,
                }
            })
            .collect()
    }

    /// Refuses a job that names a model and LoRAs that do not go together, in plain words. Models and LoRAs are named
    /// by their ids from the model list.
    pub fn check_job(&self, models: &[ModelEntry], model_id: &str, lora_ids: &[String]) -> Result<(), String> {
        let model = models.iter().find(|m| m.id == model_id && is_base_model(m.kind)).ok_or_else(|| "That model is not installed.".to_string())?;
        for id in lora_ids {
            let lora = models.iter().find(|m| &m.id == id && m.kind == "lora").ok_or_else(|| "A LoRA named in the job is not installed.".to_string())?;
            match self.lora_fit(model, lora) {
                Verdict::Fits => {}
                Verdict::No(why) => return Err(format!("{} cannot be used with {}: {why}", lora.name, model.name)),
                Verdict::Unverified(why) => return Err(format!("{} is not confirmed to work with {}: {why}", lora.name, model.name)),
            }
        }
        if let Some(bundle) = self.bundles(models).into_iter().find(|b| b.model_id == model.id)
            && bundle.complete == Some(false)
        {
            let missing: Vec<&str> = bundle.parts.iter().filter(|p| p.file_id.is_none()).map(|p| p.label.as_str()).collect();
            return Err(format!("{} is missing: {}.", model.name, missing.join(", ")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, file: &str, kind: &'static str, base: Option<&str>) -> ModelEntry {
        ModelEntry {
            id: id.into(),
            name: Path::new(file).file_stem().unwrap().to_string_lossy().into_owned(),
            version: None,
            file: file.into(),
            kind,
            base: base.map(str::to_string),
            size: 1,
            modified: 0,
            sha256: None,
            trained_words: Vec::new(),
            author: None,
            civitai: None,
            repo: None,
            nsfw: false,
            preview: false,
        }
    }

    fn store() -> Vec<ModelEntry> {
        vec![
            entry("0:DiffusionModels/flux-2-klein-4b.safetensors", "flux-2-klein-4b.safetensors", "diffusion-model", Some("Flux.2 Klein")),
            entry("0:TextEncoders/qwen_3_4b.safetensors", "qwen_3_4b.safetensors", "text-encoder", None),
            entry("0:VAE/flux2-vae.safetensors", "flux2-vae.safetensors", "vae", Some("Flux.2")),
            entry("0:Lora/klein4.safetensors", "klein4.safetensors", "lora", Some("Flux.2 Klein 4B")),
            entry("0:Lora/klein.safetensors", "klein.safetensors", "lora", Some("Flux.2 Klein")),
            entry("0:Lora/turbo.safetensors", "Flux_2-Turbo-LoRA_comfyui.safetensors", "lora", Some("Flux.2")),
            entry("0:Lora/wan.safetensors", "wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors", "lora", Some("Wan 2.2")),
            entry("0:Lora/mystery.safetensors", "mystery.safetensors", "lora", None),
            entry("0:DiffusionModels/wan2.2_i2v_low_noise_14B_fp8_scaled.safetensors", "wan2.2_i2v_low_noise_14B_fp8_scaled.safetensors", "diffusion-model", Some("Wan 2.2")),
        ]
    }

    #[test]
    fn the_catalog_loads_and_every_part_a_family_needs_exists() {
        let c = Catalog::builtin();
        for f in &c.families {
            for need in f.needs.iter().flatten() {
                for id in &need.any_of {
                    assert!(c.parts.iter().any(|p| &p.id == id && p.role == need.role), "{} needs an undefined {} part {id}", f.id, need.role);
                }
            }
            assert!(["tested", "documented", "claimed"].contains(&f.status.as_str()), "{} has a bad status", f.id);
        }
    }

    #[test]
    fn files_are_recognized_as_parts_and_families() {
        let c = Catalog::builtin();
        assert_eq!(c.part_for("text-encoder", "qwen_3_4b.safetensors").map(|p| p.id.as_str()), Some("qwen3-4b"));
        assert_eq!(c.part_for("text-encoder", "qwen_3_8b_fp8.safetensors").map(|p| p.id.as_str()), Some("qwen3-8b"));
        assert_eq!(c.part_for("vae", "ae.safetensors").map(|p| p.id.as_str()), Some("flux1-ae"));
        assert!(c.part_for("vae", "mystery-ae-thing.safetensors").is_none(), "an exact name must be exact");
        match c.resolve("flux-2-klein-4b.safetensors", Some("Flux.2 Klein")) {
            Resolved::Family(f) => assert_eq!(f.id, "flux2-klein-4b"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(c.resolve("x.safetensors", Some("Flux.2 Klein")), Resolved::Group("flux2-klein", _)));
        assert_eq!(c.resolve("x.safetensors", None), Resolved::Unknown);
    }

    #[test]
    fn a_bundle_lists_its_parts_and_the_loras_that_fit() {
        let c = Catalog::builtin();
        let models = store();
        let b = c.bundles(&models).into_iter().find(|b| b.model_id.contains("klein")).unwrap();
        assert_eq!(b.family.as_ref().unwrap().id, "flux2-klein-4b");
        assert_eq!(b.complete, Some(true));
        assert!(b.parts.iter().all(|p| p.file_id.is_some()));
        let fits = |name: &str| b.loras.iter().find(|l| l.name == name).map(|l| l.verdict.clone());
        assert_eq!(fits("klein4"), Some(Verdict::Fits));
        assert!(matches!(fits("klein"), Some(Verdict::Unverified(_))), "no size means it cannot be confirmed");
        assert!(matches!(fits("mystery"), Some(Verdict::Unverified(_))));
        assert_eq!(fits("Flux_2-Turbo-LoRA_comfyui"), None, "a Flux.2 dev LoRA does not fit Klein");
        assert_eq!(b.hidden_loras, 2, "the Flux.2 and Wan LoRAs are hidden");
    }

    #[test]
    fn a_missing_part_is_named() {
        let c = Catalog::builtin();
        let mut models = store();
        models.retain(|m| m.kind != "text-encoder");
        let b = c.bundles(&models).into_iter().find(|b| b.model_id.contains("klein")).unwrap();
        assert_eq!(b.complete, Some(false));
        let slot = b.parts.iter().find(|p| p.role == "text-encoder").unwrap();
        assert!(slot.file_id.is_none());
        assert_eq!(slot.wanted, vec!["Qwen3 4B text encoder"]);
    }

    #[test]
    fn wan_halves_pair_with_the_matching_lora() {
        let c = Catalog::builtin();
        let models = store();
        let low = models.iter().find(|m| m.file.contains("low_noise")).unwrap();
        let lora = models.iter().find(|m| m.file.contains("high_noise")).unwrap();
        match c.lora_fit(low, lora) {
            Verdict::No(why) => assert!(why.contains("high-noise")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_job_with_a_mismatched_lora_is_refused_in_plain_words() {
        let c = Catalog::builtin();
        let models = store();
        let klein = "0:DiffusionModels/flux-2-klein-4b.safetensors";
        assert_eq!(c.check_job(&models, klein, &["0:Lora/klein4.safetensors".to_string()]), Ok(()));
        let err = c.check_job(&models, klein, &["0:Lora/turbo.safetensors".to_string()]).unwrap_err();
        assert!(err.contains("Flux.2 dev") && err.contains("Flux.2 Klein 4B"), "{err}");
        let err = c.check_job(&models, klein, &["0:Lora/klein.safetensors".to_string()]).unwrap_err();
        assert!(err.contains("not confirmed"), "{err}");
        assert!(c.check_job(&models, "0:nope.safetensors", &[]).is_err());
    }

    #[test]
    fn a_job_on_a_model_missing_its_text_encoder_is_refused() {
        let c = Catalog::builtin();
        let mut models = store();
        models.retain(|m| m.kind != "text-encoder");
        let err = c.check_job(&models, "0:DiffusionModels/flux-2-klein-4b.safetensors", &[]).unwrap_err();
        assert!(err.contains("Text encoder"), "{err}");
    }

    /// Prints how the catalog reads a real model folder: `COGITATOR_MODEL_DIR=... cargo test real_folder -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_folder_report() {
        let Ok(dir) = std::env::var("COGITATOR_MODEL_DIR") else { return };
        let models = crate::modelstore::scan(&[std::path::PathBuf::from(dir)], &|_| None);
        let c = Catalog::builtin();
        for b in c.bundles(&models) {
            let fam = b.family.as_ref().map_or("?".to_string(), |f| f.name.clone());
            let missing: Vec<_> = b.parts.iter().filter(|p| p.file_id.is_none()).map(|p| p.label.as_str()).collect();
            println!("{} [{}] complete={:?} missing={:?} loras_fit={} hidden={}", b.name, fam, b.complete, missing, b.loras.len(), b.hidden_loras);
        }
        for m in models.iter().filter(|m| m.kind == "text-encoder" || m.kind == "vae") {
            println!("part {} -> {:?}", m.file, c.part_for(m.kind, &m.file).map(|p| p.id.as_str()));
        }
    }
}
