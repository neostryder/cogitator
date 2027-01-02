//! Recipes: the ComfyUI graphs Cogitator builds for a media task. A recipe is a function from validated parameters to an
//! API-format graph, plus the model files it needs, so a job can be refused with a clear reason before ComfyUI is started.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Flux.2 Klein 4B, text to image.
pub const CREATE_RECIPE: &str = "flux2-klein-create";
/// Bumped when the graph changes, so provenance says which version of the recipe made an image.
pub const CREATE_VERSION: u32 = 1;

pub const WAN_VACE: &str = "wan-vace-1.3b";
pub const WAN_MODELS: [ModelRef; 3] = [
    ModelRef { role: "diffusion_models", file: "wan2.1_vace_1.3B_fp16.safetensors" },
    ModelRef { role: "text_encoders", file: "umt5_xxl_fp8_e4m3fn_scaled.safetensors" },
    ModelRef { role: "vae", file: "wan_2.1_vae.safetensors" },
];

pub fn wan_graph(p: &CreateParams, input: &str, output: &str) -> Value {
    json!({
        "unet": {"class_type":"UNETLoader","inputs":{"unet_name":WAN_MODELS[0].file,"weight_dtype":"default"}},
        "clip": {"class_type":"CLIPLoader","inputs":{"clip_name":WAN_MODELS[1].file,"type":"wan","device":"default"}},
        "vae": {"class_type":"VAELoader","inputs":{"vae_name":WAN_MODELS[2].file}},
        "load": {"class_type":"LoadVideo","inputs":{"file":input}},
        "frames": {"class_type":"GetVideoComponents","inputs":{"video":["load",0]}},
        "edges": {"class_type":"Canny","inputs":{"image":["frames",0],"low_threshold":0.4,"high_threshold":0.8}},
        "pos": {"class_type":"CLIPTextEncode","inputs":{"clip":["clip",0],"text":p.prompt}},
        "neg": {"class_type":"CLIPTextEncode","inputs":{"clip":["clip",0],"text":"Flicker, floating subjects, distortion, text, watermarks."}},
        "vace": {"class_type":"WanVaceToVideo","inputs":{"positive":["pos",0],"negative":["neg",0],"vae":["vae",0],"control_video":["edges",0],"width":p.width,"height":p.height,"length":p.frames.unwrap_or(25),"batch_size":1,"strength":1.0}},
        "shift": {"class_type":"ModelSamplingSD3","inputs":{"model":["unet",0],"shift":8}},
        "sample": {"class_type":"KSampler","inputs":{"model":["shift",0],"positive":["vace",0],"negative":["vace",1],"latent_image":["vace",2],"seed":p.seed,"steps":p.steps,"cfg":5.0,"sampler_name":"uni_pc","scheduler":"simple","denoise":1.0}},
        "trim": {"class_type":"TrimVideoLatent","inputs":{"samples":["sample",0],"trim_amount":["vace",3]}},
        "decode": {"class_type":"VAEDecode","inputs":{"samples":["trim",0],"vae":["vae",0]}},
        "video": {"class_type":"CreateVideo","inputs":{"images":["decode",0],"fps":p.fps.unwrap_or(24)}},
        "save": {"class_type":"SaveVideo","inputs":{"video":["video",0],"filename_prefix":output,"format":"mp4","format.codec":"h264","format.codec.encoding":"auto"}}
    })
}

/// A model file a recipe loads, by the folder role ComfyUI keeps it under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRef {
    pub role: &'static str,
    pub file: &'static str,
}

pub const CREATE_MODELS: [ModelRef; 3] = [
    ModelRef { role: "diffusion_models", file: "flux-2-klein-4b.safetensors" },
    ModelRef { role: "text_encoders", file: "qwen_3_4b.safetensors" },
    ModelRef { role: "vae", file: "flux2-vae.safetensors" },
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateParams {
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub seed: u64,
    /// The model that makes it, by the name `[sd]` gives it (or `comfyui` for the ComfyUI recipe). Unset, the host's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// For a video model: how many frames, and how many per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
}

const MAX_PROMPT_CHARS: usize = 4000;

impl CreateParams {
    /// Reads a job request. Absent fields take the recipe's defaults (1024 square, 4 steps, a fresh random seed).
    pub fn from_request(req: &Value) -> Result<Self, String> {
        let prompt = req["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("a create job needs a prompt")?.to_string();
        let size = |key: &str| -> Result<u32, String> {
            match req.get(key) {
                None | Some(Value::Null) => Ok(1024),
                Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("{key} must be a whole number")),
            }
        };
        let steps = match req.get("steps") {
            None | Some(Value::Null) => 4,
            Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("steps must be a whole number")?,
        };
        let seed = match req.get("seed") {
            None | Some(Value::Null) => random_seed(),
            Some(v) => v.as_u64().ok_or("seed must be a whole number from 0 up")?,
        };
        let model = match req.get("model") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_str().map(str::trim).filter(|m| !m.is_empty()).ok_or("model must be a name")?.to_string()),
        };
        let count = |key: &str| -> Result<Option<u32>, String> {
            match req.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).map(Some).ok_or_else(|| format!("{key} must be a whole number")),
            }
        };
        let params = Self { prompt, width: size("width")?, height: size("height")?, steps, seed, model, frames: count("frames")?, fps: count("fps")? };
        params.validate()?;
        Ok(params)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(format!("the prompt may be at most {MAX_PROMPT_CHARS} characters"));
        }
        for (name, v) in [("width", self.width), ("height", self.height)] {
            if !(256..=2048).contains(&v) || v % 16 != 0 {
                return Err(format!("{name} must be a multiple of 16 from 256 to 2048"));
            }
        }
        if !(1..=50).contains(&self.steps) {
            return Err("steps must be from 1 to 50".into());
        }
        if self.frames.is_some_and(|f| !(1..=241).contains(&f)) {
            return Err("frames must be from 1 to 241".into());
        }
        if self.fps.is_some_and(|f| !(1..=60).contains(&f)) {
            return Err("fps must be from 1 to 60".into());
        }
        Ok(())
    }

    /// The parameters as the provenance block records them.
    pub fn as_json(&self) -> Value {
        let mut out = json!({"prompt": self.prompt, "width": self.width, "height": self.height, "steps": self.steps, "seed": self.seed, "cfg": 1.0, "sampler": "euler"});
        for (key, value) in [("model", self.model.as_deref().map(Value::from)), ("frames", self.frames.map(Value::from)), ("fps", self.fps.map(Value::from))] {
            if let Some(value) = value {
                out[key] = value;
            }
        }
        out
    }
}

fn random_seed() -> u64 {
    let mut raw = [0u8; 8];
    getrandom::fill(&mut raw).expect("the system random source");
    // ComfyUI's seed widgets top out at 2^63 - 1 in some front ends; staying below keeps every client able to replay it.
    u64::from_le_bytes(raw) >> 1
}

/// The Flux.2 Klein text-to-image graph. Klein is distilled for a few steps at CFG 1, and takes no negative prompt, so the
/// negative side is the positive conditioning zeroed out.
pub fn create_graph(p: &CreateParams, filename_prefix: &str) -> Value {
    json!({
        "unet": {"class_type": "UNETLoader", "inputs": {"unet_name": CREATE_MODELS[0].file, "weight_dtype": "default"}},
        "clip": {"class_type": "CLIPLoader", "inputs": {"clip_name": CREATE_MODELS[1].file, "type": "flux2"}},
        "vae": {"class_type": "VAELoader", "inputs": {"vae_name": CREATE_MODELS[2].file}},
        "pos": {"class_type": "CLIPTextEncode", "inputs": {"text": p.prompt, "clip": ["clip", 0]}},
        "neg": {"class_type": "ConditioningZeroOut", "inputs": {"conditioning": ["pos", 0]}},
        "lat": {"class_type": "EmptyFlux2LatentImage", "inputs": {"width": p.width, "height": p.height, "batch_size": 1}},
        "sched": {"class_type": "Flux2Scheduler", "inputs": {"steps": p.steps, "width": p.width, "height": p.height}},
        "samp": {"class_type": "KSamplerSelect", "inputs": {"sampler_name": "euler"}},
        "noise": {"class_type": "RandomNoise", "inputs": {"noise_seed": p.seed}},
        "guide": {"class_type": "CFGGuider", "inputs": {"model": ["unet", 0], "positive": ["pos", 0], "negative": ["neg", 0], "cfg": 1.0}},
        "sca": {"class_type": "SamplerCustomAdvanced", "inputs": {"noise": ["noise", 0], "guider": ["guide", 0], "sampler": ["samp", 0], "sigmas": ["sched", 0], "latent_image": ["lat", 0]}},
        "dec": {"class_type": "VAEDecode", "inputs": {"samples": ["sca", 0], "vae": ["vae", 0]}},
        "save": {"class_type": "SaveImage", "inputs": {"images": ["dec", 0], "filename_prefix": filename_prefix}},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_fill_in_size_steps_and_a_seed() {
        let p = CreateParams::from_request(&json!({"prompt": "  a teapot "})).unwrap();
        assert_eq!((p.prompt.as_str(), p.width, p.height, p.steps), ("a teapot", 1024, 1024, 4));
        let q = CreateParams::from_request(&json!({"prompt": "a teapot"})).unwrap();
        assert_ne!(p.seed, q.seed, "two requests with no seed get different seeds");
    }

    #[test]
    fn an_explicit_seed_is_kept_so_a_run_can_be_replayed() {
        let p = CreateParams::from_request(&json!({"prompt": "x", "seed": 77, "width": 768, "height": 512, "steps": 8})).unwrap();
        assert_eq!((p.seed, p.width, p.height, p.steps), (77, 768, 512, 8));
    }

    #[test]
    fn bad_requests_say_what_is_wrong() {
        let err = |v: Value| CreateParams::from_request(&v).unwrap_err();
        assert!(err(json!({})).contains("prompt"));
        assert!(err(json!({"prompt": "   "})).contains("prompt"));
        assert!(err(json!({"prompt": "x", "width": 1000})).contains("multiple of 16"));
        assert!(err(json!({"prompt": "x", "height": 4096})).contains("height"));
        assert!(err(json!({"prompt": "x", "steps": 0})).contains("steps"));
        assert!(err(json!({"prompt": "x", "steps": "four"})).contains("steps"));
        assert!(err(json!({"prompt": "x", "seed": -1})).contains("seed"));
        assert!(err(json!({"prompt": "x".repeat(4001)})).contains("4000"));
        assert!(err(json!({"prompt": "x", "model": 3})).contains("model"));
        assert!(err(json!({"prompt": "x", "model": "  "})).contains("model"));
        assert!(err(json!({"prompt": "x", "frames": 0})).contains("frames"));
        assert!(err(json!({"prompt": "x", "fps": 120})).contains("fps"));
    }

    #[test]
    fn a_job_can_name_its_model_and_a_clip_length() {
        let p = CreateParams::from_request(&json!({"prompt": "rain", "model": " wan-ti2v ", "frames": 33, "fps": 16})).unwrap();
        assert_eq!((p.model.as_deref(), p.frames, p.fps), (Some("wan-ti2v"), Some(33), Some(16)));
        let plain = CreateParams::from_request(&json!({"prompt": "rain"})).unwrap();
        assert_eq!((plain.model.as_deref(), plain.frames, plain.fps), (None, None, None));
        assert!(plain.as_json().get("model").is_none(), "a job that names nothing records nothing extra");
    }

    #[test]
    fn the_graph_wires_every_node_to_one_that_exists() {
        let p = CreateParams::from_request(&json!({"prompt": "a teapot", "seed": 5, "steps": 6})).unwrap();
        let graph = create_graph(&p, "cog_test");
        let nodes = graph.as_object().unwrap();
        for (name, node) in nodes {
            for (input, value) in node["inputs"].as_object().unwrap() {
                if let Some(link) = value.as_array() {
                    let target = link[0].as_str().unwrap();
                    assert!(nodes.contains_key(target), "{name}.{input} points at a missing node {target}");
                }
            }
        }
        assert_eq!(graph["noise"]["inputs"]["noise_seed"], 5);
        assert_eq!(graph["sched"]["inputs"]["steps"], 6);
        assert_eq!(graph["pos"]["inputs"]["text"], "a teapot");
        assert_eq!(graph["save"]["inputs"]["filename_prefix"], "cog_test");
    }

    #[test]
    fn the_graph_loads_exactly_the_models_the_recipe_lists() {
        let p = CreateParams::from_request(&json!({"prompt": "x"})).unwrap();
        let graph = create_graph(&p, "p");
        let loaded = [graph["unet"]["inputs"]["unet_name"].as_str().unwrap(), graph["clip"]["inputs"]["clip_name"].as_str().unwrap(), graph["vae"]["inputs"]["vae_name"].as_str().unwrap()];
        for (got, want) in loaded.iter().zip(CREATE_MODELS) {
            assert_eq!(*got, want.file);
        }
    }
}
