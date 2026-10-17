//! The installed image, video and voice models on this machine: what is in the shared model folders, what each file is,
//! and what is known about where it came from.
//!
//! Folders are classified by their name under a root (`Lora`, `VAE`, `TextEncoders` and so on, the layout Stability Matrix
//! and ComfyUI use). Civitai sidecars (`<stem>.cm-info.json`) and Cogitator's own (`<stem>.cogitator.json`) supply the
//! name, base family, trigger words and hash; a `<stem>.preview.<ext>` picture next to a model is its preview.

use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

const MODEL_EXTENSIONS: &[&str] = &["safetensors", "gguf", "ckpt", "pt", "pth", "bin", "onnx"];
const PREVIEW_EXTENSIONS: &[&str] = &["jpeg", "jpg", "png", "webp"];
const MAX_DEPTH: u32 = 5;

/// What a model file is for, taken from the folder it sits in.
pub fn kind_of_folder(folder: &str) -> &'static str {
    match folder.to_ascii_lowercase().as_str() {
        "stablediffusion" | "checkpoints" | "diffusers" => "checkpoint",
        "diffusionmodels" | "unet" => "diffusion-model",
        "lora" | "loras" | "lycoris" => "lora",
        "vae" | "approxvae" | "vae_approx" => "vae",
        "textencoders" | "clip" | "text_encoders" => "text-encoder",
        "controlnet" | "t2iadapter" | "modelpatches" => "controlnet",
        "esrgan" | "realesrgan" | "swinir" | "bsrgan" | "scunet" | "ldsr" | "gfpgan" | "codeformer" | "upscale_models" => "upscaler",
        "clipvision" | "clip_vision" | "ipadapter" | "ipadapters15" | "ipadaptersxl" | "stylemodels" | "gligen" => "adapter",
        "sams" | "ultralytics" | "backgroundremoval" | "afterdetailer" | "deepdanbooru" => "detector",
        "embeddings" => "embedding",
        "audioencoders" => "audio",
        "svd" | "karlo" | "hypernetwork" | "promptexpansion" => "other",
        _ => "other",
    }
}

/// A best guess at the model family from its file name, for files with no sidecar. Unknown names give `None`.
pub fn base_from_name(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase().replace(['_', ' '], "-");
    let has = |s: &str| n.contains(s);
    if has("krea") {
        Some("Krea 2")
    } else if has("flux-2") || has("flux2") {
        Some(if has("klein") { "Flux.2 Klein" } else { "Flux.2" })
    } else if has("flux") {
        Some("Flux.1")
    } else if has("wan2.2") || has("wan-2.2") || has("wan22") {
        Some("Wan 2.2")
    } else if has("wan2.1") || has("wan-2.1") {
        Some("Wan 2.1")
    } else if has("qwen-image") {
        Some("Qwen-Image")
    } else if has("sdxl") || has("xl-base") {
        Some("SDXL")
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CivitaiRef {
    pub model_id: u64,
    pub version_id: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelEntry {
    /// Stable handle for the preview route: the folder index and the path under it.
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub file: String,
    pub kind: &'static str,
    pub base: Option<String>,
    pub size: u64,
    pub modified: u64,
    pub sha256: Option<String>,
    pub trained_words: Vec<String>,
    pub author: Option<String>,
    pub civitai: Option<CivitaiRef>,
    /// The repository a Cogitator install came from, as `owner/name`.
    pub repo: Option<String>,
    pub nsfw: bool,
    pub preview: bool,
}

fn is_model(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| MODEL_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

fn mtime(md: &std::fs::Metadata) -> u64 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

fn sidecar(model: &Path, suffix: &str) -> Option<Value> {
    let stem = model.file_stem()?.to_string_lossy().into_owned();
    let text = std::fs::read_to_string(model.with_file_name(format!("{stem}.{suffix}"))).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn preview_file(model: &Path) -> Option<PathBuf> {
    let stem = model.file_stem()?.to_string_lossy().into_owned();
    PREVIEW_EXTENSIONS.iter().map(|e| model.with_file_name(format!("{stem}.preview.{e}"))).find(|p| p.is_file())
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn words(v: &Value, key: &str) -> Vec<String> {
    match v.get(key) {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        Some(Value::String(s)) => s.split(',').map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// Reads one file's entry. `rel` is its path under the root, with `/` separators; `hash_of` supplies a hash computed
/// earlier when the sidecars carry none.
fn entry_for(root_index: usize, rel: &str, path: &Path, hash_of: &dyn Fn(&Path) -> Option<String>) -> Option<ModelEntry> {
    let md = std::fs::metadata(path).ok()?;
    let file = path.file_name()?.to_string_lossy().into_owned();
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let kind = rel.split('/').next().filter(|_| rel.contains('/')).map_or("other", kind_of_folder);
    let civitai = sidecar(path, "cm-info.json");
    let own = sidecar(path, "cogitator.json");
    let info = own.as_ref().or(civitai.as_ref());
    let sha256 = info
        .and_then(|v| v.get("Hashes").and_then(|h| h.get("SHA256")).and_then(Value::as_str).or_else(|| v.get("sha256").and_then(Value::as_str)))
        .map(str::to_ascii_lowercase)
        .or_else(|| hash_of(path));
    let name = info.and_then(|v| text(v, "ModelName").or_else(|| text(v, "name"))).unwrap_or_else(|| stem.clone());
    let reference = civitai.as_ref().and_then(|v| Some(CivitaiRef { model_id: v.get("ModelId")?.as_u64()?, version_id: v.get("VersionId")?.as_u64()? }));
    Some(ModelEntry {
        id: format!("{root_index}:{rel}"),
        version: info.and_then(|v| text(v, "VersionName").or_else(|| text(v, "version"))),
        base: info.and_then(|v| text(v, "BaseModel").or_else(|| text(v, "base"))).or_else(|| base_from_name(&stem).map(str::to_string)),
        trained_words: info.map(|v| words(v, "TrainedWords")).filter(|w| !w.is_empty()).or_else(|| info.map(|v| words(v, "trained_words"))).unwrap_or_default(),
        author: info.and_then(|v| text(v, "AuthorUsername").or_else(|| text(v, "author"))),
        repo: own.as_ref().and_then(|v| text(v, "repo")),
        nsfw: info.and_then(|v| v.get("Nsfw").or_else(|| v.get("nsfw")).and_then(Value::as_bool)).unwrap_or(false),
        preview: preview_file(path).is_some(),
        size: md.len(),
        modified: mtime(&md),
        name,
        file,
        kind,
        sha256,
        civitai: reference,
    })
}

fn walk(root_index: usize, root: &Path, dir: &Path, depth: u32, hash_of: &dyn Fn(&Path) -> Option<String>, out: &mut Vec<ModelEntry>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<_> = read.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for item in items {
        let path = item.path();
        if path.is_dir() {
            if depth > 0 {
                walk(root_index, root, &path, depth - 1, hash_of, out);
            }
        } else if is_model(&path)
            && let Ok(rel) = path.strip_prefix(root)
        {
            let rel = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            out.extend(entry_for(root_index, &rel, &path, hash_of));
        }
    }
}

/// Every model file under the roots, newest first within each kind's folder order.
pub fn scan(roots: &[PathBuf], hash_of: &dyn Fn(&Path) -> Option<String>) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        walk(i, root, root, MAX_DEPTH, hash_of, &mut out);
    }
    out
}

fn safe_relative(rel: &str) -> bool {
    !rel.is_empty() && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)))
}

/// The preview picture for the model an `id` names, if there is one. The id is `<root index>:<relative path>`; anything
/// that would leave the root is refused.
pub fn preview_for(roots: &[PathBuf], id: &str) -> Option<PathBuf> {
    let (index, rel) = id.split_once(':')?;
    let root = roots.get(index.parse::<usize>().ok()?)?;
    if !safe_relative(rel) {
        return None;
    }
    let model = root.join(rel);
    is_model(&model).then(|| preview_file(&model)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &Path) -> Option<String> {
        None
    }

    fn put(root: &Path, rel: &str, bytes: &[u8]) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    #[test]
    fn folders_decide_the_kind() {
        assert_eq!(kind_of_folder("Lora"), "lora");
        assert_eq!(kind_of_folder("LyCORIS"), "lora");
        assert_eq!(kind_of_folder("DiffusionModels"), "diffusion-model");
        assert_eq!(kind_of_folder("TextEncoders"), "text-encoder");
        assert_eq!(kind_of_folder("ESRGAN"), "upscaler");
        assert_eq!(kind_of_folder("Mystery"), "other");
    }

    #[test]
    fn a_family_is_guessed_from_the_file_name() {
        assert_eq!(base_from_name("flux-2-klein-4b"), Some("Flux.2 Klein"));
        assert_eq!(base_from_name("Flux_2-Turbo-LoRA_comfyui"), Some("Flux.2"));
        assert_eq!(base_from_name("wan2.2_i2v_lightx2v_4steps_lora"), Some("Wan 2.2"));
        assert_eq!(base_from_name("qwen_3_4b"), None);
    }

    #[test]
    fn a_scan_finds_models_and_reads_a_civitai_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "Lora/style.safetensors", b"12345");
        put(dir.path(), "Lora/style.preview.png", b"png");
        put(
            dir.path(),
            "Lora/style.cm-info.json",
            br#"{"ModelId":7,"VersionId":9,"ModelName":"Painted Style","VersionName":"v2","BaseModel":"Flux.2 Klein","TrainedWords":["pnt"],"Hashes":{"SHA256":"ABCDEF"},"AuthorUsername":"someone","Nsfw":false}"#,
        );
        put(dir.path(), "VAE/flux2-vae.safetensors", b"vv");
        put(dir.path(), "Lora/readme.txt", b"not a model");
        let found = scan(&[dir.path().to_path_buf()], &none);
        assert_eq!(found.len(), 2);
        let lora = found.iter().find(|m| m.kind == "lora").unwrap();
        assert_eq!(lora.name, "Painted Style");
        assert_eq!(lora.version.as_deref(), Some("v2"));
        assert_eq!(lora.base.as_deref(), Some("Flux.2 Klein"));
        assert_eq!(lora.trained_words, vec!["pnt"]);
        assert_eq!(lora.sha256.as_deref(), Some("abcdef"));
        assert_eq!(lora.civitai, Some(CivitaiRef { model_id: 7, version_id: 9 }));
        assert_eq!(lora.size, 5);
        assert!(lora.preview);
        let vae = found.iter().find(|m| m.kind == "vae").unwrap();
        assert_eq!(vae.name, "flux2-vae");
        assert_eq!(vae.base.as_deref(), Some("Flux.2"));
        assert!(!vae.preview);
    }

    #[test]
    fn a_cached_hash_fills_in_when_no_sidecar_has_one() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "VAE/a.safetensors", b"x");
        let found = scan(&[dir.path().to_path_buf()], &|_| Some("deadbeef".to_string()));
        assert_eq!(found[0].sha256.as_deref(), Some("deadbeef"));
    }

    #[test]
    fn a_preview_is_found_by_id_and_a_path_out_of_the_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "Lora/a.safetensors", b"x");
        put(dir.path(), "Lora/a.preview.jpeg", b"jpg");
        put(dir.path(), "secret.png", b"s");
        let roots = vec![dir.path().to_path_buf()];
        assert!(preview_for(&roots, "0:Lora/a.safetensors").is_some());
        assert!(preview_for(&roots, "0:../a.safetensors").is_none());
        assert!(preview_for(&roots, "0:Lora/../../x.safetensors").is_none());
        assert!(preview_for(&roots, "1:Lora/a.safetensors").is_none());
        assert!(preview_for(&roots, "0:secret.png").is_none(), "only a model file's preview is served");
    }
}
