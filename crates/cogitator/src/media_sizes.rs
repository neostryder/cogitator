//! Weight builds and memory estimates for media task lists.

use crate::fit::{self, HostSpec, Tier};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Build {
    pub name: String,
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Size {
    pub bytes: u64,
    pub build: String,
    pub fit: String,
    pub builds: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub budget_mb: u64,
}

pub fn host_summary(host: Option<&HostSpec>) -> Option<Host> {
    host.map(|h| Host { name: h.name.clone(), budget_mb: h.budget_mb })
}

fn precision(path: &str) -> String {
    let tokens: Vec<_> = path.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    for (i, token) in tokens.iter().enumerate() {
        if token.starts_with("fp8") {
            let suffix = tokens.get(i + 1).filter(|t| t.starts_with("e4m3") || t.starts_with("e5m2"));
            return suffix.map_or_else(|| token.to_string(), |s| format!("{token}_{s}"));
        }
        if ["nvfp4", "mxfp4", "int8", "int4", "fp16", "bf16", "fp32"].contains(token) {
            return token.to_string();
        }
    }
    "default".into()
}

pub fn huggingface(record: &Value) -> Vec<Build> {
    let mut builds: BTreeMap<String, Option<u64>> = BTreeMap::new();
    for file in record["siblings"].as_array().into_iter().flatten() {
        let Some(path) = file["rfilename"].as_str() else { continue };
        let path = path.to_ascii_lowercase();
        let name = path.rsplit('/').next().unwrap_or(&path);
        if path.contains("mmproj") || ["tokenizer", "optimizer", "scheduler", "training_args", "rng_state", "scaler"].iter().any(|p| name.starts_with(p)) { continue }
        let build = if path.ends_with(".gguf") {
            crate::resolver::parse_quant(&path)
        } else if [".safetensors", ".ckpt", ".pt", ".pth", ".bin"].iter().any(|ext| path.ends_with(ext)) {
            precision(&path)
        } else { continue };
        let bytes = file["size"].as_u64().or_else(|| file["lfs"]["size"].as_u64());
        let total = builds.entry(build).or_insert(Some(0));
        *total = total.and_then(|n| n.checked_add(bytes?));
    }
    builds.into_iter().map(|(name, bytes)| Build { name, bytes }).collect()
}

pub(crate) fn newest_version(record: &Value) -> Option<&Value> {
    record["modelVersions"].as_array().into_iter().flatten().enumerate().max_by_key(|(i, v)| (v["publishedAt"].as_str().and_then(crate::trending::timestamp), std::cmp::Reverse(*i))).map(|(_, v)| v)
}

pub fn civitai(record: &Value) -> Vec<Build> {
    let newest = newest_version(record);
    newest.into_iter().flat_map(|v| v["files"].as_array().into_iter().flatten()).filter(|f| f["type"].as_str() == Some("Model")).map(|file| {
        let metadata = &file["metadata"];
        let labels: Vec<_> = ["fp", "size"].iter().filter_map(|key| metadata[key].as_str().filter(|s| !s.is_empty())).collect();
        let name = if labels.is_empty() { metadata["format"].as_str().or_else(|| file["format"].as_str()).filter(|s| !s.is_empty()).unwrap_or("default").to_string() } else { labels.join(" ") };
        let bytes = file["sizeKB"].as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n < u64::MAX as f64 / 1024.0).map(|n| (n * 1024.0).round() as u64);
        Build { name, bytes }
    }).collect()
}

pub fn best(builds: &[Build], host: Option<&HostSpec>) -> Option<Size> {
    let known: Vec<_> = builds.iter().filter_map(|b| Some((b, b.bytes?))).collect();
    let tier = |bytes: u64| host.map_or(Tier::Unknown, |h| fit::assess(bytes.div_ceil(1_000_000).saturating_add(fit::COMPUTE_MB), None, h).tier);
    let (build, bytes) = known.iter().filter(|(_, bytes)| tier(*bytes) == Tier::Gpu).min_by_key(|(_, bytes)| std::cmp::Reverse(*bytes)).or_else(|| known.iter().min_by_key(|(_, bytes)| *bytes))?;
    let fit = match tier(*bytes) { Tier::Gpu => "gpu", Tier::Split => "split", Tier::Cpu => "cpu", Tier::No => "no", Tier::Unknown => "unknown" };
    Some(Size { bytes: *bytes, build: build.name.clone(), fit: fit.into(), builds: known.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(bytes: &str) -> Value { serde_json::from_str(bytes).unwrap() }

    #[test]
    fn gguf_shards_quants_and_mixed_formats_keep_weight_sizes() {
        let builds = huggingface(&record(include_str!("../tests/fixtures/media-size-gguf.sample.json")));
        assert_eq!(builds, [("Q2_K", None), ("Q4_K_M", Some(4_000_000_000)), ("Q6_K", Some(6_000_000_001)), ("Q8_0", Some(8_000_000_000)), ("fp16", Some(16_000_000_000))].map(|(name, bytes)| Build { name: name.into(), bytes }));
    }

    #[test]
    fn component_folders_sum_by_precision_and_skip_non_weights() {
        let builds = huggingface(&record(include_str!("../tests/fixtures/media-size-diffusers.sample.json")));
        assert_eq!(builds, [("bf16", 8_100_000_000), ("default", 7_100_000_000), ("fp8_e4m3fn", 4_000_000_000), ("fp8r", 4_100_000_000), ("nvfp4", 2_000_000_000)].map(|(name, bytes)| Build { name: name.into(), bytes: Some(bytes) }));
        for name in ["nvfp4", "mxfp4", "fp8", "fp8r", "fp8_e4m3fn", "fp8_e5m2", "int8", "int4", "fp16", "bf16", "fp32"] {
            assert_eq!(precision(&format!("variants/{name}/weights.safetensors")), name);
        }
    }

    #[test]
    fn incomplete_and_overflowing_builds_are_unknown() {
        let builds = huggingface(&serde_json::json!({"siblings": [
            {"rfilename": "model-fp16-1.safetensors", "size": 100},
            {"rfilename": "model-fp16-2.safetensors"},
            {"rfilename": "model-int8-1.bin", "size": u64::MAX},
            {"rfilename": "model-int8-2.bin", "size": 1}
        ]}));
        assert!(builds.iter().all(|b| b.bytes.is_none()));
        assert!(best(&builds, None).is_none());
        assert!(best(&huggingface(&serde_json::json!({})), None).is_none());
    }

    #[test]
    fn civitai_uses_newest_model_files_and_metadata() {
        let builds = civitai(&record(include_str!("../tests/fixtures/media-size-civitai.sample.json")));
        assert_eq!(builds, [("fp16 pruned", Some(5_120_000_000)), ("fp8", Some(2_560_000_512)), ("PickleTensor", Some(6_144_000_000)), ("default", Some(6_144_001_024)), ("fp32", None)].map(|(name, bytes)| Build { name: name.into(), bytes }));
        assert_eq!(best(&builds, None).unwrap().builds, 4);
        let mut model = record(include_str!("../tests/fixtures/media-size-civitai.sample.json"));
        model["modelVersions"].as_array_mut().unwrap().reverse();
        assert_eq!(civitai(&model), builds);
        for version in model["modelVersions"].as_array_mut().unwrap() { version.as_object_mut().unwrap().remove("publishedAt"); }
        assert_eq!(civitai(&model)[0].bytes, Some(102_400));
        assert_eq!(civitai(&serde_json::json!({"modelVersions": [{"files": [{"type": "Model", "sizeKB": 1.25, "format": "GGUF"}]}]}))[0], Build { name: "GGUF".into(), bytes: Some(1280) });
    }

    fn host(budget_mb: u64) -> HostSpec {
        HostSpec { name: "fixture-host".into(), up: true, this_machine: true, budget_mb, free_mb: 0, ram_mb: 64_000, unified: false, backend: "cuda".into(), os: "windows".into(), arch: "x86_64".into(), gpu: None, platform_known: true, url: None }
    }

    #[test]
    fn best_is_largest_gpu_build_else_smallest_including_unknown_hosts() {
        let builds = huggingface(&record(include_str!("../tests/fixtures/media-size-gguf.sample.json")));
        let selected = best(&builds, Some(&host(8_000))).unwrap();
        assert_eq!((selected.build.as_str(), selected.fit.as_str(), selected.builds), ("Q6_K", "gpu", 4));
        let selected = best(&builds, Some(&host(3_000))).unwrap();
        assert_eq!((selected.build.as_str(), selected.fit.as_str()), ("Q4_K_M", "split"));
        for host in [None, Some(host(0)), Some(HostSpec { up: false, ..host(8_000) })] {
            let selected = best(&builds, host.as_ref()).unwrap();
            assert_eq!((selected.build.as_str(), selected.fit.as_str()), ("Q4_K_M", "unknown"));
        }
        let single = &builds[2..3];
        for (host, expected) in [(host(9_000), "gpu"), (host(3_000), "split"), (host(500), "cpu"), (HostSpec { backend: "cpu".into(), ..host(9_000) }, "cpu"), (HostSpec { ram_mb: 6_144, ..host(3_000) }, "no")] {
            let selected = best(single, Some(&host)).unwrap();
            assert_eq!((selected.build.as_str(), selected.fit.as_str(), selected.builds), ("Q6_K", expected, 1));
        }
        assert_eq!(best(single, None).unwrap().fit, "unknown");
    }

    #[test]
    fn fit_rounds_up_and_includes_only_the_compute_allowance() {
        let builds = [Build { name: "single".into(), bytes: Some(1_000_000_001) }];
        assert_eq!(best(&builds, Some(&host(1_451))).unwrap().fit, "gpu");
        assert_eq!(best(&builds, Some(&host(1_450))).unwrap().fit, "split");
        let tied = [Build { name: "first".into(), bytes: Some(1_000) }, Build { name: "second".into(), bytes: Some(1_000) }];
        assert_eq!(best(&tied, Some(&host(2_000))).unwrap().build, "first");
        assert_eq!(best(&tied, None).unwrap().build, "first");
    }

    #[test]
    fn host_fallback_selects_named_then_this_machine_then_first() {
        let first = HostSpec { name: "first".into(), this_machine: false, ..host(1_000) };
        let local = host(8_000);
        let hosts = [first, local];
        assert_eq!(crate::browse::pick_host(&hosts, "first").unwrap().name, "first");
        for name in ["", "missing"] { assert_eq!(crate::browse::pick_host(&hosts, name).unwrap().name, "fixture-host"); }
        assert_eq!(crate::browse::pick_host(&hosts[..1], "missing").unwrap().name, "first");
        assert!(crate::browse::pick_host(&[], "missing").is_none());
        assert!(host_summary(None).is_none());
    }
}
