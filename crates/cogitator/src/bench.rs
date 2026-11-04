//! The model comparison harness. A suite is a folder of inputs with reference answers and a list of metrics. A run sends every input to one
//! model and appends one line to `<data_dir>/bench/results.jsonl`, so models of any type are compared on the same inputs and the same scoring.

use crate::client::Gateway;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runner {
    /// `/v1/chat/completions`; an input with a file sends it as an image.
    Chat,
    /// `/v1/audio/transcriptions` on each input's audio file.
    Asr,
    /// `/v1/audio/speech` on each input's text, then a judge model transcribes the audio and the transcript is compared with the text.
    Tts,
    /// A shell command from `--command` that prints the answer; for models that are not behind the gateway yet. `--command` turns any
    /// suite with a file per input into a command run.
    Command,
    /// `/v1/systemone` on a decision model: the input's text is the state and the suite's `labels` are the options of one choice question.
    /// The answer is the option with the highest probability.
    Systemone,
    /// `/v1/cogitator/read` on each input's image, the model being the effort level (`fast`, `balanced`, or `thorough`): the layered
    /// reader that merges several models. The answer is the merged text.
    Read,
}

impl Runner {
    /// The runner a `--runner` flag names. Only runners that need nothing beyond text inputs can replace a suite's own.
    pub fn from_name(name: &str) -> Result<Runner> {
        match name {
            "chat" => Ok(Runner::Chat),
            "systemone" => Ok(Runner::Systemone),
            "read" => Ok(Runner::Read),
            other => bail!("--runner takes chat, systemone, or read, not {other}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Input {
    pub id: String,
    /// A file in the suite folder: an image or page for chat and command runs, audio for asr.
    #[serde(default)]
    pub file: Option<String>,
    /// Text to speak (tts) or to put after the prompt (chat). A tts input's text is also its reference.
    #[serde(default)]
    pub text: Option<String>,
    /// A reference answer in a file of the suite folder.
    #[serde(default)]
    pub expected: Option<String>,
    #[serde(default)]
    pub expected_text: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Suite {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// Raised whenever the inputs or references change; the report compares only the current version.
    pub version: u32,
    pub runner: Runner,
    pub description: String,
    /// The first metric ranks the report.
    pub metrics: Vec<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    /// The question a decision model answers (systemone); the prompt is used when this is left out.
    #[serde(default)]
    pub question: Option<String>,
    /// The options of the decision model's choice question, each with a description (systemone); the keys are the labels the references use.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub voice: Option<String>,
    /// The transcription model that judges a tts run; `--judge` overrides it.
    #[serde(default)]
    pub judge: Option<String>,
    #[serde(rename = "input")]
    pub inputs: Vec<Input>,
    #[serde(skip)]
    pub dir: PathBuf,
}

const METRICS: [&str; 5] = ["similarity", "wer", "table_f1", "rtf", "exact"];

/// Whether a bigger value is better.
pub fn higher_is_better(metric: &str) -> bool {
    !matches!(metric, "wer" | "rtf")
}

impl Suite {
    pub fn load(file: &Path) -> Result<Suite> {
        let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let mut suite: Suite = toml::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
        suite.dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        suite.validate().with_context(|| format!("suite {}", suite.name))?;
        Ok(suite)
    }

    fn validate(&self) -> Result<()> {
        if self.metrics.is_empty() {
            bail!("list at least one metric");
        }
        for m in &self.metrics {
            if !METRICS.contains(&m.as_str()) {
                bail!("unknown metric {m}; known metrics are {}", METRICS.join(", "));
            }
            if m == "rtf" && self.runner != Runner::Tts {
                bail!("rtf measures speech, so only a tts suite can use it");
            }
        }
        if self.inputs.is_empty() {
            bail!("list at least one input");
        }
        let mut seen = std::collections::HashSet::new();
        let needs_reference = self.metrics.iter().any(|m| m != "rtf");
        for i in &self.inputs {
            if !seen.insert(i.id.as_str()) {
                bail!("input id {} appears twice", i.id);
            }
            if needs_reference && self.reference(i)?.is_none() {
                bail!("input {} has no reference: give expected, expected_text, or text", i.id);
            }
            match self.runner {
                Runner::Asr if i.file.is_none() => bail!("input {} needs an audio file", i.id),
                Runner::Tts if i.text.is_none() => bail!("input {} needs the text to speak", i.id),
                Runner::Command if i.file.is_none() => bail!("input {} needs a file for the command", i.id),
                Runner::Read if i.file.is_none() => bail!("input {} needs an image to read", i.id),
                _ => {}
            }
        }
        if self.runner == Runner::Chat && self.prompt.is_none() {
            bail!("a chat suite needs a prompt");
        }
        if self.runner == Runner::Systemone {
            self.check_systemone()?;
        }
        Ok(())
    }

    /// A decision run needs the labels and a state (the input's text) for every input.
    fn check_systemone(&self) -> Result<()> {
        if self.labels.len() < 2 {
            bail!("a systemone suite needs a [labels] table with at least two labels");
        }
        if self.question.is_none() && self.prompt.is_none() {
            bail!("a systemone suite needs a question (or a prompt)");
        }
        if let Some(missing) = self.inputs.iter().find(|i| i.text.is_none()) {
            bail!("input {} needs text, which is the state the decision model reads", missing.id);
        }
        Ok(())
    }

    /// A suite whose only labels are `true` and `false` asks a yes-or-no question, which a decision model answers as a probability.
    fn is_noul(&self) -> bool {
        self.labels.len() == 2 && self.labels.contains_key("true") && self.labels.contains_key("false")
    }

    fn reference(&self, input: &Input) -> Result<Option<String>> {
        if let Some(t) = &input.expected_text {
            return Ok(Some(t.clone()));
        }
        if let Some(f) = &input.expected {
            let path = self.dir.join(f);
            return Ok(Some(std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?));
        }
        Ok(if self.runner == Runner::Tts { input.text.clone() } else { None })
    }
}

/// Every suite under `dir` (`<dir>/<type>/<suite>/suite.toml`), in folder order.
pub fn load_suites(dir: &Path) -> Result<Vec<Suite>> {
    let mut out = Vec::new();
    for kind in sorted_dirs(dir)? {
        for folder in sorted_dirs(&kind)? {
            let file = folder.join("suite.toml");
            if file.exists() {
                out.push(Suite::load(&file)?);
            }
        }
    }
    Ok(out)
}

fn sorted_dirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    v.sort();
    Ok(v)
}

pub fn find_suite(dir: &Path, name: &str) -> Result<Suite> {
    let suites = load_suites(dir)?;
    let names: Vec<String> = suites.iter().map(|s| s.name.clone()).collect();
    suites.into_iter().find(|s| s.name == name).with_context(|| format!("no suite named {name} under {}; found: {}", dir.display(), names.join(", ")))
}

// ---- Metrics ----

/// Plain text for comparing: markdown decoration and table rules removed, whitespace collapsed.
fn plain(s: &str) -> String {
    let kept: Vec<String> = s
        .lines()
        .filter(|l| !l.trim().chars().all(|c| matches!(c, '-' | ':' | '|' | ' ')) || l.trim().is_empty())
        .map(|l| l.chars().filter(|c| !matches!(c, '|' | '#' | '*' | '`')).collect::<String>())
        .collect();
    kept.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn edit_distance<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, y) in b.iter().enumerate() {
            let cost = if x == y { 0 } else { 1 };
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// 1 for identical text, 0 for nothing in common, after `plain`.
pub fn similarity(output: &str, reference: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (plain(output).chars().collect(), plain(reference).chars().collect());
    let longest = a.len().max(b.len());
    if longest == 0 { 1.0 } else { 1.0 - edit_distance(&a, &b) as f64 / longest as f64 }
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !(c.is_alphanumeric() || c == '\'')).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// Word error rate: word edits against the reference, divided by the reference length. Lower is better and it can pass 1.
pub fn wer(output: &str, reference: &str) -> f64 {
    let (a, b) = (words(output), words(reference));
    if b.is_empty() {
        return if a.is_empty() { 0.0 } else { 1.0 };
    }
    edit_distance(&a, &b) as f64 / b.len() as f64
}

fn table_cells(s: &str) -> Vec<String> {
    let mut cells = Vec::new();
    for line in s.lines().filter(|l| l.contains('|')) {
        for cell in line.split('|').map(str::trim) {
            let rule = cell.chars().all(|c| matches!(c, '-' | ':' | ' '));
            if !cell.is_empty() && !rule {
                cells.push(cell.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase());
            }
        }
    }
    cells
}

/// F1 of the table cells (the pieces between `|` marks) the output shares with the reference, counting repeats.
pub fn table_f1(output: &str, reference: &str) -> f64 {
    let (got, want) = (table_cells(output), table_cells(reference));
    if want.is_empty() {
        return if got.is_empty() { 1.0 } else { 0.0 };
    }
    let mut pool: HashMap<&str, usize> = HashMap::new();
    for c in &want {
        *pool.entry(c.as_str()).or_default() += 1;
    }
    let mut hit = 0usize;
    for c in &got {
        if let Some(n) = pool.get_mut(c.as_str())
            && *n > 0
        {
            *n -= 1;
            hit += 1;
        }
    }
    if hit == 0 {
        return 0.0;
    }
    let (p, r) = (hit as f64 / got.len() as f64, hit as f64 / want.len() as f64);
    2.0 * p * r / (p + r)
}

/// 1 when the first word of the answer matches the first word of the reference, ignoring case and punctuation, else 0; for suites whose
/// answer is a label such as yes, no, or a category name.
pub fn exact(output: &str, reference: &str) -> f64 {
    match (words(output).first(), words(reference).first()) {
        (Some(a), Some(b)) if a == b => 1.0,
        _ => 0.0,
    }
}

// ---- Runners ----

struct Output {
    text: String,
    gen_seconds: f64,
    audio_seconds: Option<f64>,
    tokens: Option<u64>,
    served_by: Option<String>,
}

/// Length of a WAV file in seconds, from its header.
pub fn wav_seconds(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut pos, mut byte_rate) = (12usize, 0u32);
    while pos + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        match &bytes[pos..pos + 4] {
            b"fmt " if pos + 20 <= bytes.len() => byte_rate = u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().ok()?),
            b"data" if byte_rate > 0 => {
                let len = size.min(bytes.len().saturating_sub(pos + 8));
                return Some(len as f64 / byte_rate as f64);
            }
            _ => {}
        }
        pos += 8 + size + (size & 1);
    }
    None
}

fn mime_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

async fn transcribe(gw: &Gateway, model: &str, name: &str, mime: &str, bytes: Vec<u8>) -> Result<(String, Option<String>)> {
    let part = reqwest::multipart::Part::bytes(bytes).file_name(name.to_string()).mime_str(mime)?;
    let form = reqwest::multipart::Form::new().text("model", model.to_string()).part("file", part);
    let resp = gw.post_form("/v1/audio/transcriptions", form).await?;
    let text = resp["text"].as_str().context("the transcription had no text")?.to_string();
    Ok((text, resp["x_cogitator_model"].as_str().map(String::from)))
}

async fn run_chat(gw: &Gateway, suite: &Suite, input: &Input, model: &str) -> Result<Output> {
    use base64::Engine as _;
    let prompt = suite.prompt.clone().unwrap_or_default();
    let prompt = match &input.text {
        Some(t) => format!("{prompt}\n\n{t}"),
        None => prompt,
    };
    let content = match &input.file {
        Some(f) => {
            let path = suite.dir.join(f);
            let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let url = format!("data:{};base64,{}", mime_of(&path), base64::engine::general_purpose::STANDARD.encode(bytes));
            json!([{ "type": "text", "text": prompt }, { "type": "image_url", "image_url": { "url": url } }])
        }
        None => json!(prompt),
    };
    let body = json!({ "model": model, "temperature": 0, "messages": [{ "role": "user", "content": content }] });
    let started = Instant::now();
    let resp = gw.post("/v1/chat/completions", &body).await?;
    let gen_seconds = started.elapsed().as_secs_f64();
    let text = resp["choices"][0]["message"]["content"].as_str().context("the answer had no content")?.to_string();
    Ok(Output { text, gen_seconds, audio_seconds: None, tokens: resp["usage"]["completion_tokens"].as_u64(), served_by: resp["x_cogitator_model"].as_str().map(String::from) })
}

async fn run_read(gw: &Gateway, suite: &Suite, input: &Input, effort: &str) -> Result<Output> {
    use base64::Engine as _;
    let file = input.file.as_deref().context("no image to read")?;
    let path = suite.dir.join(file);
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let url = format!("data:{};base64,{}", mime_of(&path), base64::engine::general_purpose::STANDARD.encode(bytes));
    let body = json!({ "effort": effort, "regions": [{ "id": input.id, "kind": "page", "image": url }] });
    let started = Instant::now();
    let resp = gw.post("/v1/cogitator/read", &body).await?;
    let gen_seconds = started.elapsed().as_secs_f64();
    let region = &resp["regions"][0];
    let text = region["text"].as_str().context("the reading had no text")?.to_string();
    let readers: Vec<&str> = region["readers"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    Ok(Output { text, gen_seconds, audio_seconds: None, tokens: None, served_by: Some(readers.join("+")) })
}

/// A yes-or-no answer as a label: the probability of true at or above one half reads as true.
fn noul_label(p: f64) -> &'static str {
    if p >= 0.5 { "true" } else { "false" }
}

async fn run_systemone(gw: &Gateway, suite: &Suite, input: &Input, model: &str) -> Result<Output> {
    let question = suite.question.as_ref().or(suite.prompt.as_ref()).context("no question")?;
    let text_state = input.text.as_deref().unwrap_or_default();
    // A pilot's state is a JSON object; send it as one, since the adapters were trained on that shape.
    let state = serde_json::from_str::<Value>(text_state).ok().filter(|v| v.is_object() || v.is_array()).unwrap_or_else(|| json!(text_state));
    let noul = suite.is_noul();
    let kind = if noul { "noul" } else { "choice" };
    let body = json!({
        "model": model,
        "state": state,
        "questions": { "label": { "type": kind, "instructions": question, "criteria": suite.labels } }
    });
    let started = Instant::now();
    let resp = gw.post("/v1/systemone", &body).await?;
    let gen_seconds = started.elapsed().as_secs_f64();
    let text = if noul {
        let p = resp["answers"]["label"]["noul"].as_f64().context("the answer had no probability")?;
        noul_label(p).to_string()
    } else {
        resp["answers"]["label"]["choice"].as_str().context("the answer had no choice")?.to_string()
    };
    Ok(Output { text, gen_seconds, audio_seconds: None, tokens: None, served_by: None })
}

async fn run_asr(gw: &Gateway, suite: &Suite, input: &Input, model: &str) -> Result<Output> {
    let file = input.file.as_deref().unwrap_or_default();
    let path = suite.dir.join(file);
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let audio_seconds = wav_seconds(&bytes);
    let started = Instant::now();
    let (text, served_by) = transcribe(gw, model, file, mime_of(&path), bytes).await?;
    Ok(Output { text, gen_seconds: started.elapsed().as_secs_f64(), audio_seconds, tokens: None, served_by })
}

async fn run_tts(gw: &Gateway, suite: &Suite, input: &Input, model: &str, judge: &str, audio_dir: &Path) -> Result<Output> {
    let spoken = input.text.as_deref().unwrap_or_default();
    let mut body = json!({ "model": model, "input": spoken, "response_format": "wav" });
    if let Some(v) = &suite.voice {
        body["voice"] = json!(v);
    }
    let started = Instant::now();
    let (audio, _) = gw.post_bytes("/v1/audio/speech", &body).await?;
    let gen_seconds = started.elapsed().as_secs_f64();
    std::fs::create_dir_all(audio_dir)?;
    std::fs::write(audio_dir.join(format!("{}.wav", input.id)), &audio)?;
    let audio_seconds = wav_seconds(&audio);
    let (text, _) = transcribe(gw, judge, &format!("{}.wav", input.id), "audio/wav", audio).await?;
    Ok(Output { text, gen_seconds, audio_seconds, tokens: None, served_by: None })
}

async fn run_command(template: &str, suite: &Suite, input: &Input, model: &str) -> Result<Output> {
    let file = input.file.as_deref().unwrap_or_default();
    let path = std::path::absolute(suite.dir.join(file))?;
    let line = template.replace("{input}", &path.to_string_lossy()).replace("{model}", model);
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.raw_arg("/D /S /C").raw_arg(format!("\"{line}\"")).creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&line);
        c
    };
    let started = Instant::now();
    let out = cmd.stdin(std::process::Stdio::null()).output().await.context("starting the command")?;
    let gen_seconds = started.elapsed().as_secs_f64();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("the command failed ({}): {}", out.status, err.lines().last().unwrap_or(""));
    }
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let text = serde_json::from_str::<Value>(stdout.trim()).ok().and_then(|v| v["text"].as_str().map(String::from)).unwrap_or(stdout);
    Ok(Output { text, gen_seconds, audio_seconds: None, tokens: None, served_by: None })
}

// ---- Runs and records ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputResult {
    pub id: String,
    pub scores: BTreeMap<String, f64>,
    pub seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub ts: u64,
    pub suite: String,
    pub suite_version: u32,
    pub kind: String,
    pub runner: Runner,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub host: String,
    pub build: String,
    /// Free and total video memory of the first GPU on the machine that ran the harness, in MB, before the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mb: Option<(u64, u64)>,
    pub inputs: Vec<InputResult>,
    /// The mean of each metric over the inputs that produced one.
    pub aggregate: BTreeMap<String, f64>,
    pub seconds_total: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_second: Option<f64>,
    pub failed: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub model: String,
    pub command: Option<String>,
    /// Replaces the suite's runner; `chat` or `systemone`.
    pub runner: Option<String>,
    pub judge: Option<String>,
    pub quant: Option<String>,
    pub note: Option<String>,
}

fn score_all(metrics: &[String], reference: Option<&str>, out: &Output) -> BTreeMap<String, f64> {
    let mut scores = BTreeMap::new();
    for m in metrics {
        let value = match (m.as_str(), reference) {
            ("similarity", Some(r)) => Some(similarity(&out.text, r)),
            ("wer", Some(r)) => Some(wer(&out.text, r)),
            ("table_f1", Some(r)) => Some(table_f1(&out.text, r)),
            ("exact", Some(r)) => Some(exact(&out.text, r)),
            ("rtf", _) => out.audio_seconds.filter(|a| *a > 0.0).map(|a| out.gen_seconds / a),
            _ => None,
        };
        if let Some(v) = value {
            scores.insert(m.clone(), v);
        }
    }
    scores
}

fn host_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "unknown".into())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn safe(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') { c } else { '_' }).collect()
}

pub fn results_path(data_dir: &Path) -> PathBuf {
    data_dir.join("bench").join("results.jsonl")
}

/// Runs every input of a suite on one model. The gateway is needed for every runner except `command`.
pub async fn run(suite: &Suite, opts: &RunOptions, gw: Option<&Gateway>, data_dir: &Path) -> Result<RunRecord> {
    let runner = match (&opts.command, &opts.runner) {
        (Some(_), _) => Runner::Command,
        (None, Some(name)) => Runner::from_name(name)?,
        (None, None) => suite.runner,
    };
    if runner == Runner::Systemone {
        suite.check_systemone()?;
    }
    let judge = opts.judge.clone().or_else(|| suite.judge.clone());
    if runner == Runner::Tts && judge.is_none() {
        bail!("a tts suite needs a judge: pass --judge <transcription model>");
    }
    if runner == Runner::Command && opts.command.is_none() {
        bail!("a command suite needs --command, with {{input}} where the file path goes");
    }
    if runner == Runner::Command && let Some(missing) = suite.inputs.iter().find(|i| i.file.is_none()) {
        bail!("input {} has no file, so a command cannot run on it", missing.id);
    }
    let gateway = || gw.context("this suite runs through the gateway: set COGITATOR_KEY or COGITATOR_KEY_FILE");
    let audio_dir = data_dir.join("bench").join("audio").join(safe(&suite.name)).join(safe(&opts.model));
    let gpu_mb = crate::vram::read().device;
    let started = Instant::now();
    let mut results = Vec::new();
    for input in &suite.inputs {
        let reference = suite.reference(input)?;
        let outcome = match runner {
            Runner::Chat => run_chat(gateway()?, suite, input, &opts.model).await,
            Runner::Asr => run_asr(gateway()?, suite, input, &opts.model).await,
            Runner::Tts => run_tts(gateway()?, suite, input, &opts.model, judge.as_deref().unwrap_or_default(), &audio_dir).await,
            Runner::Command => run_command(opts.command.as_deref().unwrap_or_default(), suite, input, &opts.model).await,
            Runner::Systemone => run_systemone(gateway()?, suite, input, &opts.model).await,
            Runner::Read => run_read(gateway()?, suite, input, &opts.model).await,
        };
        results.push(match outcome {
            Ok(out) => InputResult {
                id: input.id.clone(),
                scores: score_all(&suite.metrics, reference.as_deref(), &out),
                seconds: out.gen_seconds,
                tokens: out.tokens,
                served_by: out.served_by,
                error: None,
            },
            Err(e) => InputResult { id: input.id.clone(), scores: BTreeMap::new(), seconds: 0.0, tokens: None, served_by: None, error: Some(format!("{e:#}")) },
        });
    }
    let mut aggregate = BTreeMap::new();
    for m in &suite.metrics {
        let values: Vec<f64> = results.iter().filter_map(|r| r.scores.get(m)).copied().collect();
        if !values.is_empty() {
            aggregate.insert(m.clone(), values.iter().sum::<f64>() / values.len() as f64);
        }
    }
    let (tokens, token_seconds) = results.iter().filter(|r| r.tokens.is_some()).fold((0u64, 0.0f64), |(t, s), r| (t + r.tokens.unwrap_or(0), s + r.seconds));
    let record = RunRecord {
        ts: now(),
        suite: suite.name.clone(),
        suite_version: suite.version,
        kind: suite.kind.clone(),
        runner,
        model: opts.model.clone(),
        quant: opts.quant.clone(),
        judge: if runner == Runner::Tts { judge } else { None },
        note: opts.note.clone(),
        host: host_name(),
        build: format!("cogitator {}", env!("CARGO_PKG_VERSION")),
        gpu_mb,
        failed: results.iter().filter(|r| r.error.is_some()).count(),
        seconds_total: started.elapsed().as_secs_f64(),
        tokens_per_second: if token_seconds > 0.0 { Some(tokens as f64 / token_seconds) } else { None },
        inputs: results,
        aggregate,
    };
    append(data_dir, &record)?;
    Ok(record)
}

fn append(data_dir: &Path, record: &RunRecord) -> Result<()> {
    use std::io::Write as _;
    let path = results_path(data_dir);
    std::fs::create_dir_all(path.parent().context("no results folder")?)?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).with_context(|| format!("opening {}", path.display()))?;
    writeln!(file, "{}", serde_json::to_string(record)?)?;
    Ok(())
}

pub fn load_records(data_dir: &Path) -> Result<Vec<RunRecord>> {
    let path = results_path(data_dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(text.lines().filter(|l| !l.trim().is_empty()).filter_map(|l| serde_json::from_str(l).ok()).collect())
}

fn date(ts: u64) -> String {
    let days = (ts / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The comparison table for one suite: the latest run of each model on the suite's current version, best first.
pub fn report(suite: &Suite, records: &[RunRecord]) -> String {
    let mut latest: BTreeMap<String, &RunRecord> = BTreeMap::new();
    let mut older = 0usize;
    for r in records.iter().filter(|r| r.suite == suite.name) {
        if r.suite_version != suite.version {
            older += 1;
            continue;
        }
        let key = format!("{} {}", r.model, r.quant.as_deref().unwrap_or(""));
        if latest.get(&key).is_none_or(|l| l.ts <= r.ts) {
            latest.insert(key, r);
        }
    }
    let mut rows: Vec<&RunRecord> = latest.into_values().collect();
    let rank = &suite.metrics[0];
    rows.sort_by(|a, b| {
        let (x, y) = (a.aggregate.get(rank).copied(), b.aggregate.get(rank).copied());
        let order = match (x, y) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
            (Some(_), None) => std::cmp::Ordering::Greater,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (None, None) => std::cmp::Ordering::Equal,
        };
        if higher_is_better(rank) { order.reverse() } else { order }
    });
    let mut out = format!("{} (v{}, {}): {}\n", suite.name, suite.version, suite.kind, suite.description);
    if rows.is_empty() {
        out.push_str("no runs yet\n");
    } else {
        out.push_str(&format!("{:<34} {:<10}", "model", "quant"));
        for m in &suite.metrics {
            out.push_str(&format!(" {m:>10}"));
        }
        out.push_str(&format!(" {:>8} {:>7} {:>6}  {:<12} {}\n", "s/input", "tok/s", "failed", "host", "date"));
        for r in rows {
            out.push_str(&format!("{:<34} {:<10}", r.model, r.quant.as_deref().unwrap_or("")));
            for m in &suite.metrics {
                match r.aggregate.get(m) {
                    Some(v) => out.push_str(&format!(" {v:>10.3}")),
                    None => out.push_str(&format!(" {:>10}", "-")),
                }
            }
            let per_input = r.inputs.iter().filter(|i| i.error.is_none()).map(|i| i.seconds).sum::<f64>() / r.inputs.iter().filter(|i| i.error.is_none()).count().max(1) as f64;
            let tps = r.tokens_per_second.map(|t| format!("{t:.1}")).unwrap_or_else(|| "-".into());
            out.push_str(&format!(" {per_input:>8.2} {tps:>7} {:>6}  {:<12} {}\n", r.failed, r.host, date(r.ts)));
        }
    }
    if older > 0 {
        out.push_str(&format!("({older} run(s) on an older version of this suite are not shown)\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_ignores_markdown_decoration_and_spacing() {
        let reference = "Chapter 4: Equipment\nItem | Name | Cost\nItem 01 | Rapier | 47 gp";
        let output = "# Chapter 4: Equipment\n\n| Item | Name | Cost |\n|------|------|------|\n| Item 01 | Rapier | 47 gp |";
        assert!((similarity(output, reference) - 1.0).abs() < 1e-9);
        assert!(similarity("nothing alike here", reference) < 0.5);
        assert_eq!(similarity("", ""), 1.0);
    }

    #[test]
    fn word_error_rate_counts_word_edits_against_the_reference() {
        assert_eq!(wer("the cat sat", "the cat sat"), 0.0);
        assert!((wer("the cat sat", "the dog sat") - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(wer("The cat, sat!", "the cat sat"), 0.0);
        assert_eq!(wer("", "one two"), 1.0);
        assert!(wer("a b c d", "a") > 1.0);
    }

    #[test]
    fn table_f1_matches_cells_in_any_markdown_layout() {
        let reference = "Item | Name | Cost\nItem 01 | Rapier | 47 gp\nItem 02 | Rapier | 47 gp";
        let plain_rows = "| Item | Name | Cost |\n|---|---|---|\n| Item 01 | Rapier | 47 gp |\n| Item 02 | Rapier | 47 gp |";
        assert!((table_f1(plain_rows, reference) - 1.0).abs() < 1e-9);
        let missing_row = "Item | Name | Cost\nItem 01 | Rapier | 47 gp";
        let f1 = table_f1(missing_row, reference);
        assert!(f1 > 0.7 && f1 < 1.0, "{f1}");
        assert_eq!(table_f1("no table here", reference), 0.0);
    }

    #[test]
    fn exact_compares_the_first_word_of_a_label_answer() {
        assert_eq!(exact("Bug.", "bug"), 1.0);
        assert_eq!(exact("  YES, because it is", "yes"), 1.0);
        assert_eq!(exact("feature request", "bug"), 0.0);
        assert_eq!(exact("", "bug"), 0.0);
    }

    #[test]
    fn a_wav_header_gives_its_length() {
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&[1, 0, 1, 0]);
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&32_000u32.to_le_bytes());
        wav.extend_from_slice(&[2, 0, 16, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&64_000u32.to_le_bytes());
        wav.extend_from_slice(&vec![0u8; 64_000]);
        assert!((wav_seconds(&wav).unwrap() - 2.0).abs() < 1e-9);
        assert!(wav_seconds(b"not a wav").is_none());
    }

    #[test]
    fn dates_are_utc_calendar_days() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_762_128_000), "2025-11-03");
    }

    fn write_suite(dir: &Path, extra: &str) -> PathBuf {
        let folder = dir.join("document").join("demo");
        std::fs::create_dir_all(folder.join("inputs")).unwrap();
        std::fs::write(folder.join("inputs").join("a.txt"), "Item | Name\nItem 01 | Rapier").unwrap();
        std::fs::write(folder.join("a.md"), "Item | Name\nItem 01 | Rapier").unwrap();
        let file = folder.join("suite.toml");
        std::fs::write(
            &file,
            format!(
                "name = \"demo\"\ntype = \"document\"\nversion = 1\nrunner = \"command\"\ndescription = \"A demo.\"\nmetrics = [\"similarity\", \"table_f1\"]\n{extra}\n[[input]]\nid = \"a\"\nfile = \"inputs/a.txt\"\nexpected = \"a.md\"\n"
            ),
        )
        .unwrap();
        file
    }

    #[test]
    fn a_suite_loads_and_rejects_bad_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let file = write_suite(dir.path(), "");
        let suite = Suite::load(&file).unwrap();
        assert_eq!(suite.inputs.len(), 1);
        assert_eq!(find_suite(dir.path(), "demo").unwrap().version, 1);
        let text = std::fs::read_to_string(&file).unwrap().replace("table_f1", "rtf");
        std::fs::write(&file, text).unwrap();
        assert!(Suite::load(&file).unwrap_err().to_string().contains("suite demo") || format!("{:#}", Suite::load(&file).unwrap_err()).contains("rtf"));
    }

    #[tokio::test]
    async fn a_command_run_scores_the_output_and_appends_one_record() {
        let dir = tempfile::tempdir().unwrap();
        let suite = Suite::load(&write_suite(dir.path(), "")).unwrap();
        let data = tempfile::tempdir().unwrap();
        let cat = if cfg!(windows) { "type \"{input}\"" } else { "cat \"{input}\"" };
        let good = run(&suite, &RunOptions { model: "echo".into(), command: Some(cat.into()), ..Default::default() }, None, data.path()).await.unwrap();
        assert_eq!(good.failed, 0);
        assert!((good.aggregate["similarity"] - 1.0).abs() < 1e-9);
        assert!((good.aggregate["table_f1"] - 1.0).abs() < 1e-9);
        let bad = run(&suite, &RunOptions { model: "broken".into(), command: Some("exit 3".into()), ..Default::default() }, None, data.path()).await.unwrap();
        assert_eq!(bad.failed, 1);
        assert!(bad.inputs[0].error.as_deref().unwrap_or("").contains("failed"));
        let records = load_records(data.path()).unwrap();
        assert_eq!(records.len(), 2);
        let table = report(&suite, &records);
        assert!(table.contains("echo") && table.contains("broken"));
        assert!(table.find("echo").unwrap() < table.find("broken").unwrap(), "{table}");
    }

    #[tokio::test]
    async fn a_command_turns_a_gateway_suite_into_a_command_run() {
        let dir = tempfile::tempdir().unwrap();
        let file = write_suite(dir.path(), "prompt = \"Read it.\"");
        let text = std::fs::read_to_string(&file).unwrap().replace("runner = \"command\"", "runner = \"chat\"");
        std::fs::write(&file, text).unwrap();
        let suite = Suite::load(&file).unwrap();
        let data = tempfile::tempdir().unwrap();
        let cat = if cfg!(windows) { "type \"{input}\"" } else { "cat \"{input}\"" };
        let rec = run(&suite, &RunOptions { model: "local-ocr".into(), command: Some(cat.into()), ..Default::default() }, None, data.path()).await.unwrap();
        assert_eq!(rec.runner, Runner::Command);
        assert_eq!(rec.failed, 0);
        let err = run(&suite, &RunOptions { model: "x".into(), ..Default::default() }, None, data.path()).await.unwrap_err();
        assert!(err.to_string().contains("gateway"));
    }

    #[tokio::test]
    async fn a_command_suite_without_a_command_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let suite = Suite::load(&write_suite(dir.path(), "")).unwrap();
        let err = run(&suite, &RunOptions { model: "x".into(), ..Default::default() }, None, dir.path()).await.unwrap_err();
        assert!(err.to_string().contains("--command"));
    }

    #[test]
    fn a_probability_of_true_reads_at_one_half() {
        assert_eq!(noul_label(0.5), "true");
        assert_eq!(noul_label(0.49), "false");
    }

    #[tokio::test]
    async fn a_systemone_run_needs_labels_and_text() {
        let dir = tempfile::tempdir().unwrap();
        let file = write_suite(dir.path(), "prompt = \"Which label?\"");
        let text = std::fs::read_to_string(&file).unwrap().replace("runner = \"command\"", "runner = \"chat\"");
        std::fs::write(&file, text).unwrap();
        let suite = Suite::load(&file).unwrap();
        let err = run(&suite, &RunOptions { model: "x".into(), runner: Some("systemone".into()), ..Default::default() }, None, dir.path()).await.unwrap_err();
        assert!(err.to_string().contains("[labels]"), "{err}");
        let bad = run(&suite, &RunOptions { model: "x".into(), runner: Some("asr".into()), ..Default::default() }, None, dir.path()).await.unwrap_err();
        assert!(bad.to_string().contains("--runner takes"), "{bad}");
    }
}
