//! A small client for ComfyUI's HTTP API: submit a graph, wait for it, fetch what it saved, stop it, give its memory back.

use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum ComfyError {
    #[error("ComfyUI is not reachable: {0}")]
    Unreachable(String),
    /// ComfyUI refused the graph before running it (a missing model, a bad value). The text is its own explanation.
    #[error("ComfyUI refused the job: {0}")]
    Rejected(String),
    /// The graph ran and failed.
    #[error("the job failed: {0}")]
    Failed(String),
    #[error("the job did not finish in time")]
    TimedOut,
    #[error("the job was cancelled")]
    Cancelled,
}

impl From<reqwest::Error> for ComfyError {
    fn from(e: reqwest::Error) -> Self {
        ComfyError::Unreachable(e.to_string())
    }
}

/// One file a job saved, as ComfyUI names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputFile {
    pub filename: String,
    pub subfolder: String,
    pub kind: String,
}

#[derive(Clone)]
pub struct ComfyClient {
    base: String,
    http: reqwest::Client,
}

/// Marks Cogitator's own jobs in ComfyUI's queue, to tell them apart from work other programs sent directly.
const CLIENT_ID: &str = "cogitator";

impl ComfyClient {
    pub fn new(base: &str) -> Self {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().expect("http client");
        Self { base: base.trim_end_matches('/').to_string(), http }
    }

    /// The address of a ComfyUI that Cogitator started on `port`.
    pub fn local(port: u16) -> Self {
        Self::new(&format!("http://127.0.0.1:{port}"))
    }

    /// Queues an API-format graph and returns ComfyUI's id for it.
    pub async fn submit(&self, graph: &Value) -> Result<String, ComfyError> {
        let resp = self.http.post(format!("{}/prompt", self.base)).json(&json!({"prompt": graph, "client_id": CLIENT_ID})).send().await?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(ComfyError::Rejected(explain_rejection(&body)));
        }
        body["prompt_id"].as_str().map(str::to_string).ok_or_else(|| ComfyError::Rejected("ComfyUI returned no job id".into()))
    }

    /// Waits for a queued graph. `cancelled` is asked on every poll; when it says yes the running job is interrupted.
    pub async fn wait(&self, id: &str, deadline: Duration, cancelled: impl Fn() -> bool) -> Result<Vec<OutputFile>, ComfyError> {
        let started = Instant::now();
        let mut interrupted = false;
        loop {
            if cancelled() && !interrupted {
                interrupted = true;
                self.cancel(id).await;
            }
            if let Some(result) = self.finished(id).await? {
                return match result {
                    Ok(_) if interrupted => Err(ComfyError::Cancelled),
                    Ok(files) => Ok(files),
                    Err(_) if interrupted => Err(ComfyError::Cancelled),
                    Err(e) => Err(e),
                };
            }
            if interrupted && !self.queued(id).await {
                return Err(ComfyError::Cancelled);
            }
            if started.elapsed() > deadline {
                self.cancel(id).await;
                return Err(ComfyError::TimedOut);
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    /// `Some` once ComfyUI has finished the job, with its outputs or its failure.
    async fn finished(&self, id: &str) -> Result<Option<Result<Vec<OutputFile>, ComfyError>>, ComfyError> {
        let history: Value = self.http.get(format!("{}/history/{id}", self.base)).send().await?.json().await.unwrap_or(Value::Null);
        let Some(entry) = history.get(id) else { return Ok(None) };
        let status = &entry["status"];
        if status["completed"].is_null() {
            return Ok(None);
        }
        if status["status_str"].as_str() != Some("success") {
            return Ok(Some(Err(ComfyError::Failed(failure_text(status)))));
        }
        Ok(Some(Ok(outputs_of(&entry["outputs"]))))
    }

    /// Running or waiting jobs that Cogitator did not send, or `None` when ComfyUI does not give its queue.
    pub async fn outside_jobs(&self) -> Option<usize> {
        let resp = self.http.get(format!("{}/queue", self.base)).timeout(Duration::from_secs(2)).send().await.ok()?;
        let queue = resp.json::<Value>().await.ok()?;
        let lists: Vec<&Vec<Value>> = ["queue_running", "queue_pending"].iter().filter_map(|k| queue[k].as_array()).collect();
        if lists.is_empty() {
            return None;
        }
        // The fourth field of a queue entry holds what was submitted beside the graph.
        Some(lists.into_iter().flatten().filter(|job| job.get(3).and_then(|extra| extra["client_id"].as_str()) != Some(CLIENT_ID)).count())
    }

    /// Whether the job is still in ComfyUI's queue (running or pending).
    async fn queued(&self, id: &str) -> bool {
        let Ok(resp) = self.http.get(format!("{}/queue", self.base)).send().await else { return true };
        let Ok(queue) = resp.json::<Value>().await else { return true };
        ["queue_running", "queue_pending"]
            .iter()
            .filter_map(|k| queue[k].as_array())
            .flatten()
            .any(|item| item.get(1).and_then(Value::as_str) == Some(id))
    }

    /// Stops a job: interrupts it if it is running, and removes it if it is still waiting.
    pub async fn cancel(&self, id: &str) {
        let _ = self.http.post(format!("{}/queue", self.base)).json(&json!({"delete": [id]})).send().await;
        let _ = self.http.post(format!("{}/interrupt", self.base)).send().await;
    }

    /// The bytes of a file a job saved.
    pub async fn fetch(&self, file: &OutputFile) -> Result<Vec<u8>, ComfyError> {
        let url = reqwest::Url::parse_with_params(&format!("{}/view", self.base), [("filename", &file.filename), ("subfolder", &file.subfolder), ("type", &file.kind)])
            .map_err(|e| ComfyError::Failed(e.to_string()))?;
        let resp = self.http.get(url).send().await?;
        if !resp.status().is_success() {
            return Err(ComfyError::Failed(format!("ComfyUI would not serve {} ({})", file.filename, resp.status())));
        }
        Ok(resp.bytes().await?.to_vec())
    }

    /// Unloads every model and returns the video memory to the desktop, leaving the process running.
    pub async fn free(&self) -> Result<(), ComfyError> {
        self.http.post(format!("{}/free", self.base)).json(&json!({"unload_models": true, "free_memory": true})).send().await?;
        Ok(())
    }

    /// ComfyUI's own report of its version and devices.
    pub async fn system_stats(&self) -> Result<Value, ComfyError> {
        Ok(self.http.get(format!("{}/system_stats", self.base)).send().await?.json().await?)
    }
}

fn outputs_of(outputs: &Value) -> Vec<OutputFile> {
    let Some(nodes) = outputs.as_object() else { return Vec::new() };
    let mut ids: Vec<&String> = nodes.keys().collect();
    ids.sort();
    let mut files = Vec::new();
    for id in ids {
        for key in ["images", "gifs", "audio", "videos"] {
            for f in nodes[id][key].as_array().into_iter().flatten() {
                if let Some(filename) = f["filename"].as_str() {
                    files.push(OutputFile {
                        filename: filename.to_string(),
                        subfolder: f["subfolder"].as_str().unwrap_or("").to_string(),
                        kind: f["type"].as_str().unwrap_or("output").to_string(),
                    });
                }
            }
        }
    }
    files
}

/// ComfyUI explains a refusal in `error.message`, and per node in `node_errors`.
fn explain_rejection(body: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(m) = body["error"]["message"].as_str() {
        parts.push(m.to_string());
    }
    if let Some(d) = body["error"]["details"].as_str().filter(|d| !d.is_empty()) {
        parts.push(d.to_string());
    }
    for (node, e) in body["node_errors"].as_object().into_iter().flatten() {
        for err in e["errors"].as_array().into_iter().flatten() {
            let msg = err["message"].as_str().unwrap_or("");
            let detail = err["details"].as_str().unwrap_or("");
            parts.push(format!("node {node}: {msg} {detail}").trim().to_string());
        }
    }
    if parts.is_empty() { "no reason given".into() } else { parts.join("; ") }
}

/// The message of the `execution_error` event in a failed job's history.
fn failure_text(status: &Value) -> String {
    for m in status["messages"].as_array().into_iter().flatten() {
        if m.get(0).and_then(Value::as_str) == Some("execution_error") {
            let d = &m[1];
            let text = d["exception_message"].as_str().unwrap_or("").trim();
            let kind = d["exception_type"].as_str().unwrap_or("");
            return match (kind.is_empty(), text.is_empty()) {
                (_, true) => "ComfyUI reported an execution error".into(),
                (true, false) => text.to_string(),
                (false, false) => format!("{kind}: {text}"),
            };
        }
    }
    "ComfyUI reported an execution error".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_are_listed_in_node_order() {
        let outputs = json!({"9": {"images": [{"filename": "a.png", "subfolder": "", "type": "output"}]}, "10": {"images": [{"filename": "b.png", "subfolder": "x", "type": "temp"}]}});
        let files = outputs_of(&outputs);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].filename, "b.png");
        assert_eq!(files[1].filename, "a.png");
        assert_eq!(files[0].subfolder, "x");
    }

    #[test]
    fn a_rejection_reads_as_a_sentence() {
        let body = json!({"error": {"message": "Prompt outputs failed validation", "details": ""}, "node_errors": {"3": {"errors": [{"message": "Value not in list", "details": "unet_name: 'x' not in []"}]}}});
        let text = explain_rejection(&body);
        assert!(text.contains("failed validation"));
        assert!(text.contains("node 3: Value not in list"));
        assert_eq!(explain_rejection(&Value::Null), "no reason given");
    }

    #[test]
    fn a_failed_job_reports_its_exception() {
        let status = json!({"status_str": "error", "messages": [["execution_start", {}], ["execution_error", {"exception_type": "OutOfMemoryError", "exception_message": "CUDA out of memory"}]]});
        assert_eq!(failure_text(&status), "OutOfMemoryError: CUDA out of memory");
        assert_eq!(failure_text(&json!({})), "ComfyUI reported an execution error");
    }
}
