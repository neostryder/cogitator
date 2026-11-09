//! A small client for stable-diffusion.cpp's native `sd-server` API: submit an image or video job, poll it, stop it.
//!
//! The server holds one loaded model and runs one job at a time. A job is `queued`, `generating`, and then `completed`,
//! `failed` or `cancelled`; the finished payload carries the files as base64.

use base64::Engine as _;
use cogitator_core::config::SdKind;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum SdError {
    #[error("the image engine is not reachable: {0}")]
    Unreachable(String),
    /// The server refused the request before running it. The text is its own explanation.
    #[error("the image engine refused the job: {0}")]
    Rejected(String),
    /// The job ran and failed.
    #[error("the job failed: {0}")]
    Failed(String),
    #[error("the job did not finish in time")]
    TimedOut,
    #[error("the job was cancelled")]
    Cancelled,
}

impl From<reqwest::Error> for SdError {
    fn from(e: reqwest::Error) -> Self {
        SdError::Unreachable(e.to_string())
    }
}

/// One file a finished job made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdFile {
    pub ext: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct SdClient {
    base: String,
    http: reqwest::Client,
}

impl SdClient {
    /// The address of an `sd-server` that Cogitator started on `port`.
    pub fn local(port: u16) -> Self {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().expect("http client");
        Self { base: format!("http://127.0.0.1:{port}"), http }
    }

    /// Queues a job and returns the server's id for it. `body` is the request in the server's own schema.
    pub async fn submit(&self, kind: SdKind, body: &Value) -> Result<String, SdError> {
        let path = match kind {
            SdKind::Image => "img_gen",
            SdKind::Video => "vid_gen",
        };
        let resp = self.http.post(format!("{}/sdcpp/v1/{path}", self.base)).json(body).send().await?;
        let status = resp.status();
        let reply: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(SdError::Rejected(explain(&reply, status.as_u16())));
        }
        reply["id"].as_str().map(str::to_string).ok_or_else(|| SdError::Rejected("the image engine returned no job id".into()))
    }

    /// Waits for a job. `cancelled` is asked on every poll; when it says yes the job is stopped and the wait ends as `Cancelled`.
    pub async fn wait(&self, id: &str, deadline: Duration, cancelled: impl Fn() -> bool) -> Result<Vec<SdFile>, SdError> {
        let started = Instant::now();
        let mut stopping: Option<Instant> = None;
        loop {
            if stopping.is_none() && cancelled() {
                stopping = Some(Instant::now());
                self.cancel(id).await;
            }
            let job: Value = self.http.get(format!("{}/sdcpp/v1/jobs/{id}", self.base)).send().await?.json().await.unwrap_or(Value::Null);
            match job["status"].as_str() {
                Some("completed") if stopping.is_some() => return Err(SdError::Cancelled),
                Some("completed") => return files_of(&job["result"]),
                Some("cancelled") => return Err(SdError::Cancelled),
                Some("failed") if stopping.is_some() => return Err(SdError::Cancelled),
                Some("failed") => return Err(SdError::Failed(job["error"]["message"].as_str().unwrap_or("the image engine reported a failure").to_string())),
                _ => {}
            }
            // A running job stops at a checkpoint, so a cancel that the server never acts on must not hold the queue forever.
            if stopping.is_some_and(|at| at.elapsed() > Duration::from_secs(60)) {
                return Err(SdError::Cancelled);
            }
            if started.elapsed() > deadline {
                self.cancel(id).await;
                return Err(SdError::TimedOut);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Stops a job: removes it if it is waiting, asks it to stop at its next checkpoint if it is running.
    pub async fn cancel(&self, id: &str) {
        let _ = self.http.post(format!("{}/sdcpp/v1/jobs/{id}/cancel", self.base)).send().await;
    }

    /// The server's own report of what the loaded model can do.
    pub async fn capabilities(&self) -> Result<Value, SdError> {
        Ok(self.http.get(format!("{}/sdcpp/v1/capabilities", self.base)).send().await?.json().await?)
    }
}

/// What every job asks for: the prompt, the picture size, and how it is sampled.
pub struct Sample<'a> {
    pub prompt: &'a str,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub seed: u64,
    pub cfg: Option<f32>,
    pub sampler: Option<&'a str>,
}

/// The request body for an image job.
pub fn image_request(s: &Sample) -> Value {
    image_request_with_refs(s, None)
}

pub fn image_request_with_refs(s: &Sample, ref_images: Option<&[String]>) -> Value {
    let mut body = json!({
        "prompt": s.prompt,
        "width": s.width,
        "height": s.height,
        "seed": s.seed,
        "batch_count": 1,
        "sample_params": sample_params(s.steps, s.cfg, s.sampler),
        "output_format": "png",
    });
    if let Some(images) = ref_images {
        body["ref_images"] = json!(images);
    }
    body
}

pub fn sampling_extras(body: &mut Value, sigmas: Option<&[f32]>, scheduler: Option<&str>) {
    if let Some(sigmas) = sigmas { body["sample_params"]["custom_sigmas"] = json!(sigmas); }
    if let Some(scheduler) = scheduler { body["sample_params"]["scheduler"] = json!(scheduler); }
}

/// The request body for a video job.
pub fn video_request(s: &Sample, frames: u32, fps: u32) -> Value {
    json!({
        "prompt": s.prompt,
        "width": s.width,
        "height": s.height,
        "seed": s.seed,
        "video_frames": frames,
        "fps": fps,
        "sample_params": sample_params(s.steps, s.cfg, s.sampler),
        "output_format": "webm",
    })
}

fn sample_params(steps: u32, cfg: Option<f32>, sampler: Option<&str>) -> Value {
    let mut params = json!({"sample_steps": steps});
    if let Some(cfg) = cfg {
        params["guidance"] = json!({"txt_cfg": cfg});
    }
    if let Some(sampler) = sampler {
        params["sample_method"] = json!(sampler);
    }
    params
}

fn files_of(result: &Value) -> Result<Vec<SdFile>, SdError> {
    let decode = |text: &str| base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| SdError::Failed(format!("the result could not be read: {e}")));
    let mut files = Vec::new();
    if let Some(images) = result["images"].as_array() {
        let ext = result["output_format"].as_str().unwrap_or("png").to_string();
        for image in images {
            if let Some(text) = image["b64_json"].as_str() {
                files.push(SdFile { ext: ext.clone(), bytes: decode(text)? });
            }
        }
    } else if let Some(text) = result["b64_json"].as_str() {
        files.push(SdFile { ext: result["output_format"].as_str().unwrap_or("webm").to_string(), bytes: decode(text)? });
    }
    if files.is_empty() {
        return Err(SdError::Failed("the job finished without making anything".into()));
    }
    Ok(files)
}

/// The server explains a refusal in `error`; a model that is still loading or a job queue that is full has a code of its own.
fn explain(body: &Value, status: u16) -> String {
    let text = body["error"].as_str().or_else(|| body["error"]["message"].as_str()).unwrap_or("no reason given");
    match body["code"].as_str() {
        Some(code) => format!("{text} ({code}, {status})"),
        None => format!("{text} ({status})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_references_and_sampling_extras_are_optional() {
        let sample = Sample { prompt: "a fox", width: 512, height: 768, steps: 8, seed: 7, cfg: None, sampler: None };
        let mut plain = image_request(&sample);
        sampling_extras(&mut plain, None, None);
        assert_eq!(plain, json!({"prompt": "a fox", "width": 512, "height": 768, "seed": 7, "batch_count": 1, "sample_params": {"sample_steps": 8}, "output_format": "png"}));
        assert_eq!(plain, image_request_with_refs(&sample, None));
        let mut edit = image_request_with_refs(&sample, Some(&["aGk=".into(), "eW8=".into()]));
        sampling_extras(&mut edit, Some(&[1.0, 0.5, 0.0]), Some("discrete"));
        assert_eq!(edit["ref_images"], json!(["aGk=", "eW8="]));
        assert_eq!(edit["sample_params"], json!({"sample_steps": 8, "custom_sigmas": [1.0, 0.5, 0.0], "scheduler": "discrete"}));
        let mut tuned_create = image_request(&sample);
        sampling_extras(&mut tuned_create, Some(&[1.0, 0.0]), None);
        assert!(tuned_create.get("ref_images").is_none());
        assert_eq!(tuned_create["sample_params"]["custom_sigmas"], json!([1.0, 0.0]));
        assert!(tuned_create["sample_params"].get("scheduler").is_none());
        sampling_extras(&mut plain, None, Some("discrete"));
        assert_eq!(plain["sample_params"], json!({"sample_steps": 8, "scheduler": "discrete"}));
    }

    #[test]
    fn an_image_request_carries_steps_and_only_the_settings_it_was_given() {
        let plain = image_request(&Sample { prompt: "a fox", width: 1024, height: 768, steps: 20, seed: 7, cfg: None, sampler: None });
        assert_eq!(plain["sample_params"], json!({"sample_steps": 20}));
        assert_eq!((plain["width"].as_u64(), plain["height"].as_u64(), plain["seed"].as_u64()), (Some(1024), Some(768), Some(7)));
        let tuned = image_request(&Sample { prompt: "a fox", width: 512, height: 512, steps: 8, seed: 1, cfg: Some(3.0), sampler: Some("euler") });
        assert_eq!(tuned["sample_params"]["guidance"]["txt_cfg"], 3.0);
        assert_eq!(tuned["sample_params"]["sample_method"], "euler");
    }

    #[test]
    fn a_video_request_names_frames_and_rate() {
        let body = video_request(&Sample { prompt: "rain", width: 832, height: 480, steps: 30, seed: 3, cfg: None, sampler: None }, 33, 16);
        assert_eq!((body["video_frames"].as_u64(), body["fps"].as_u64()), (Some(33), Some(16)));
        assert_eq!(body["output_format"], "webm");
        assert!(body.get("batch_count").is_none());
    }

    #[test]
    fn a_finished_image_job_decodes_each_picture() {
        let result = json!({"output_format": "png", "images": [{"index": 0, "b64_json": "aGk="}, {"index": 1, "b64_json": "eW8="}]});
        let files = files_of(&result).unwrap();
        assert_eq!(files, [SdFile { ext: "png".into(), bytes: b"hi".to_vec() }, SdFile { ext: "png".into(), bytes: b"yo".to_vec() }]);
    }

    #[test]
    fn a_finished_video_job_decodes_the_one_clip() {
        let result = json!({"output_format": "webm", "mime_type": "video/webm", "fps": 16, "frame_count": 33, "b64_json": "aGk="});
        assert_eq!(files_of(&result).unwrap(), [SdFile { ext: "webm".into(), bytes: b"hi".to_vec() }]);
    }

    #[test]
    fn a_job_that_made_nothing_or_garbled_it_is_a_failure() {
        assert!(matches!(files_of(&json!({"images": []})), Err(SdError::Failed(_))));
        assert!(matches!(files_of(&json!({"images": [{"b64_json": "!!!"}]})), Err(SdError::Failed(_))));
        assert!(matches!(files_of(&Value::Null), Err(SdError::Failed(_))));
    }

    #[test]
    fn a_refusal_reads_as_a_sentence_with_its_code() {
        assert_eq!(explain(&json!({"error": "No model is loaded", "code": "model_not_loaded"}), 503), "No model is loaded (model_not_loaded, 503)");
        assert_eq!(explain(&Value::Null, 400), "no reason given (400)");
    }
}
