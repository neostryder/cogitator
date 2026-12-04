//! The node job feed stores durable metadata snapshots.

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

const MINUTE: u64 = 60_000;
const DAY: u64 = 86_400_000;
const RETAIN_EVENTS: u64 = 7 * DAY;
const RETAIN_JOBS: u64 = 30 * DAY;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_JOBS: usize = 50_000;
const RESERVE: u64 = 8192;
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub const STAMP_HEADERS: [(&str, &str); 8] = [
    ("sessionId", "x-augur-session"),
    ("sessionTitle", "x-augur-session-title"),
    ("origin", "x-augur-origin"),
    ("originLabel", "x-augur-origin-label"),
    ("pid", "x-augur-pid"),
    ("parentPid", "x-augur-parent-pid"),
    ("host", "x-augur-host"),
    ("summary", "x-augur-summary"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    MediaJob,
    LlmRequest,
    ModelLoad,
    ModelEvict,
    Install,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Queued,
    Running,
    Stalled,
    Done,
    Failed,
    Canceled,
}

impl State {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Canceled)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stamp {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_pid: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Stamped,
    Inferred,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attribution {
    pub session: Source,
    pub origin: Source,
    pub process: Source,
    pub host: Source,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub stamp: Stamp,
    pub attribution: Attribution,
}

pub fn summary_line(text: &str) -> String {
    text.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn line(text: &str, max: usize) -> bool {
    text.encode_utf16().count() <= max && !text.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
}

fn origin(text: &str) -> bool {
    matches!(
        text,
        "claude-code" | "cli" | "mcp" | "hermes" | "scheduled-task" | "service" | "other"
    )
}

fn decode(raw: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut input = raw.bytes();
    while let Some(b) = input.next() {
        bytes.push(if b == b'%' {
            let high = (input.next()? as char).to_digit(16)?;
            let low = (input.next()? as char).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            b
        });
    }
    String::from_utf8(bytes).ok()
}

impl Metadata {
    pub fn from_headers(headers: &HeaderMap, peer: Option<SocketAddr>) -> Self {
        let parsed = (|| {
            let mut values = serde_json::Map::new();
            for (key, name) in &STAMP_HEADERS {
                if headers.get_all(*name).iter().count() > 1 {
                    return None;
                }
                if let Some(raw) = headers.get(*name) {
                    let value = decode(raw.to_str().ok()?)?;
                    let value = if matches!(*key, "pid" | "parentPid") {
                        let n: u64 = value.parse().ok()?;
                        if n == 0 || n > SAFE_INTEGER {
                            return None;
                        }
                        serde_json::json!(n)
                    } else if *key == "summary" {
                        serde_json::json!(summary_line(&value))
                    } else {
                        if !line(&value, 256) || (*key == "origin" && !origin(&value)) {
                            return None;
                        }
                        serde_json::json!(value)
                    };
                    values.insert((*key).into(), value);
                }
            }
            serde_json::from_value::<Stamp>(values.into()).ok()
        })();
        let Some(stamp) = parsed else {
            return Self::default();
        };
        let mut out = Self {
            stamp,
            ..Self::default()
        };
        let s = &out.stamp;
        if s.session_id.is_some() || s.session_title.is_some() {
            out.attribution.session = Source::Stamped;
        }
        if s.origin.is_some() || s.origin_label.is_some() {
            out.attribution.origin = Source::Stamped;
        }
        if s.pid.is_some() || s.parent_pid.is_some() {
            out.attribution.process = Source::Stamped;
        }
        if s.host.is_some() {
            out.attribution.host = Source::Stamped;
        }
        if out.attribution.origin == Source::Unknown
            && let Some(ua) = headers.get("user-agent").and_then(|v| v.to_str().ok())
        {
            out.infer_origin(ua);
        }
        if let Some(peer) = peer {
            if out.attribution.host == Source::Unknown {
                out.stamp.host = Some(peer.ip().to_string());
                out.attribution.host = Source::Inferred;
            }
            if peer.ip().is_loopback()
                && out.attribution.process == Source::Unknown
                && let Some((pid, parent, name)) = local_process(peer)
            {
                out.stamp.pid = Some(pid as u64);
                out.stamp.parent_pid = (parent > 0).then_some(parent as u64);
                out.attribution.process = Source::Inferred;
                if out.attribution.origin == Source::Unknown {
                    out.infer_origin(&name);
                }
            }
        }
        out
    }

    fn infer_origin(&mut self, name: &str) {
        let lower = name.to_ascii_lowercase();
        self.stamp.origin = Some(
            if lower.contains("hermes") {
                "hermes"
            } else if lower.contains("claude") {
                "claude-code"
            } else if lower.contains("mcp") {
                "mcp"
            } else {
                "other"
            }
            .into(),
        );
        self.stamp.origin_label = Some(summary_line(name));
        self.attribution.origin = Source::Inferred;
    }

    pub fn service() -> Self {
        Self {
            stamp: Stamp {
                origin: Some("service".into()),
                origin_label: Some("cogitator".into()),
                pid: Some(std::process::id() as u64),
                ..Stamp::default()
            },
            attribution: Attribution {
                origin: Source::Inferred,
                process: Source::Inferred,
                ..Attribution::default()
            },
        }
    }
}

#[cfg(windows)]
fn local_process(peer: SocketAddr) -> Option<(u32, u32, String)> {
    use std::ffi::c_void;
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            sort: i32,
            family: u32,
            class: u32,
            reserved: u32,
        ) -> u32;
    }
    let family = if peer.is_ipv4() { 2 } else { 23 };
    let mut size = 0;
    // SAFETY: A null table asks Windows for the required allocation size.
    unsafe { GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, family, 5, 0) };
    if size == 0 || size > 16 * 1024 * 1024 {
        return None;
    }
    let mut words = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: The aligned allocation covers the byte count reported by the Windows API.
    if unsafe { GetExtendedTcpTable(words.as_mut_ptr().cast(), &mut size, 0, family, 5, 0) } != 0 {
        return None;
    }
    let pid = match peer.ip() {
        std::net::IpAddr::V4(ip) => {
            let ip = u32::from_ne_bytes(ip.octets());
            words
                .get(1..)?
                .as_chunks::<6>()
                .0
                .iter()
                .take(words[0] as usize)
                .find(|row| row[1] == ip && u16::from_be(row[2] as u16) == peer.port())?[5]
        }
        std::net::IpAddr::V6(ip) => {
            let address: Vec<_> = ip
                .octets()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| u32::from_ne_bytes(*bytes))
                .collect();
            words
                .get(1..)?
                .as_chunks::<14>()
                .0
                .iter()
                .take(words[0] as usize)
                .find(|row| row[..4] == address && u16::from_be(row[5] as u16) == peer.port())?[13]
        }
    };
    crate::gate::process_table()
        .into_iter()
        .find(|(p, _, _)| *p == pid)
}

#[cfg(target_os = "linux")]
fn local_process(peer: SocketAddr) -> Option<(u32, u32, String)> {
    let table = std::fs::read_to_string(if peer.is_ipv4() {
        "/proc/net/tcp"
    } else {
        "/proc/net/tcp6"
    })
    .ok()?;
    let inode = socket_inode(&table, peer)?;
    let wanted = format!("socket:[{inode}]");
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    for process in crate::gate::process_table().into_iter().take(4096) {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{}/fd", process.0)) else {
            continue;
        };
        for entry in entries.take(4096).flatten() {
            if std::time::Instant::now() >= deadline {
                return None;
            }
            if std::fs::read_link(entry.path())
                .ok()
                .is_some_and(|link| link == Path::new(&wanted))
            {
                return Some(process);
            }
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn socket_inode(table: &str, peer: SocketAddr) -> Option<String> {
    let address = match peer.ip() {
        std::net::IpAddr::V4(ip) => format!("{:08X}", u32::from_ne_bytes(ip.octets())),
        std::net::IpAddr::V6(ip) => ip
            .octets()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| format!("{:08X}", u32::from_ne_bytes(*bytes)))
            .collect(),
    };
    let endpoint = format!("{address}:{:04X}", peer.port());
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        (fields.get(1) == Some(&endpoint.as_str()) && fields.get(3) == Some(&"01"))
            .then(|| fields.get(9).map(|inode| (*inode).to_string()))
            .flatten()
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn local_process(_peer: SocketAddr) -> Option<(u32, u32, String)> {
    None
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_read_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Job {
    pub id: String,
    pub node: String,
    pub local_id: String,
    pub kind: Kind,
    pub state: State,
    pub stamp: Stamp,
    pub attribution: Attribution,
    pub summary: String,
    pub summary_source: String,
    pub route: Option<String>,
    pub model: Option<String>,
    pub activity: String,
    pub created_at: u64,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    pub duration_ms: Option<u64>,
    pub updated_at: u64,
    pub last_activity_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity_line: Option<String>,
    pub parent_id: Option<String>,
    pub retry_of: Option<String>,
    pub retried_as: Option<String>,
    pub usage: Option<Usage>,
    pub exit_reason: Option<String>,
    pub compacted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: String,
    pub at: u64,
    pub job: Job,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub version: u8,
    pub node: String,
    pub events: Vec<Event>,
    pub next: String,
    pub more: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: u8,
    node: String,
    floor: String,
    jobs: Vec<Job>,
}

struct Inner {
    file: File,
    node: String,
    floor: u64,
    last: u64,
    events: VecDeque<Event>,
    jobs: BTreeMap<String, Job>,
    live: HashMap<String, String>,
    interrupted: VecDeque<String>,
    active: u64,
    bytes: u64,
    compacted_at: u64,
    compaction_failed_at: Option<u64>,
    fault: bool,
    reported_full: bool,
}

impl Inner {
    fn restore_append_position(&mut self) -> io::Result<()> {
        self.file.set_len(self.bytes)?;
        self.file.sync_all()?;
        self.file.seek(SeekFrom::Start(self.bytes))?;
        Ok(())
    }
}

pub struct JobLog {
    path: PathBuf,
    _lock: File,
    max_jobs: usize,
    max_bytes: u64,
    inner: Mutex<Inner>,
    summarizer: OnceLock<Weak<crate::manager::Manager>>,
}

fn invalid() -> io::Error {
    io::Error::other("The job log is invalid.")
}

pub(crate) fn warn_unavailable(error: &io::Error) {
    static LAST_WARNING: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST_WARNING.lock().unwrap();
    if last.is_none_or(|at| at.elapsed() >= Duration::from_millis(MINUTE)) {
        *last = Some(Instant::now());
        tracing::warn!(error = ?error.kind(), "Work is continuing without a complete job record.");
    }
}

pub fn cursor(text: &str) -> Option<u64> {
    if text.is_empty()
        || (text.starts_with('0') && text != "0")
        || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

pub fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

impl JobLog {
    pub fn open(data: &Path) -> io::Result<Arc<Self>> {
        Self::open_with_limits(data, MAX_JOBS, MAX_BYTES)
    }

    fn open_with_limits(data: &Path, max_jobs: usize, max_bytes: u64) -> io::Result<Arc<Self>> {
        type Registry = Mutex<HashMap<PathBuf, Weak<JobLog>>>;
        static OPEN: OnceLock<Registry> = OnceLock::new();
        std::fs::create_dir_all(data.join("jobs"))?;
        let path = std::fs::canonicalize(data.join("jobs"))?.join("events.jsonl");
        let mut registry = OPEN.get_or_init(Mutex::default).lock().unwrap();
        registry.retain(|_, log| log.strong_count() > 0);
        if let Some(log) = registry.get(&path).and_then(Weak::upgrade) {
            return Ok(log);
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("The job log is already open in another process."))?;
        if let Err(error) = std::fs::remove_file(path.with_extension("tmp"))
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(error = ?error.kind(), "The job log could not remove its stale rewrite file.");
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        if file.metadata()?.len() == 0 {
            let mut raw = [0u8; 16];
            getrandom::fill(&mut raw).map_err(io::Error::other)?;
            serde_json::to_writer(
                &mut file,
                &Checkpoint {
                    version: 1,
                    node: format!("node-{}", hex::encode(raw)),
                    floor: "0".into(),
                    jobs: Vec::new(),
                },
            )?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        if file.metadata()?.len() > max_bytes {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut bytes)?;
        // An interrupted append has no newline. Earlier complete records remain authoritative.
        let end = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .ok_or_else(invalid)?
            + 1;
        if end != bytes.len() {
            file.set_len(end as u64)?;
            file.sync_all()?;
        }
        let mut lines = bytes[..end]
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty());
        let checkpoint: Checkpoint = serde_json::from_slice(lines.next().ok_or_else(invalid)?)?;
        if checkpoint.version != 1 || !valid_id(&checkpoint.node) {
            return Err(invalid());
        }
        let floor = cursor(&checkpoint.floor).ok_or_else(invalid)?;
        let mut inner = Inner {
            file,
            node: checkpoint.node,
            floor,
            last: floor,
            events: VecDeque::new(),
            jobs: BTreeMap::new(),
            live: HashMap::new(),
            interrupted: VecDeque::new(),
            active: 0,
            bytes: end as u64,
            compacted_at: 0,
            compaction_failed_at: None,
            fault: false,
            reported_full: false,
        };
        for job in checkpoint.jobs {
            if job.node != inner.node
                || !valid_job(&job)
                || inner.jobs.insert(job.local_id.clone(), job).is_some()
            {
                return Err(invalid());
            }
        }
        for line in lines {
            let event: Event = serde_json::from_slice(line)?;
            let seq = cursor(&event.seq).ok_or_else(invalid)?;
            if Some(seq) != inner.last.checked_add(1)
                || event.job.node != inner.node
                || !valid_job(&event.job)
            {
                return Err(invalid());
            }
            inner.last = seq;
            inner
                .jobs
                .insert(event.job.local_id.clone(), event.job.clone());
            inner.events.push_back(event);
        }
        inner.active = inner
            .jobs
            .values()
            .filter(|job| !job.state.terminal())
            .count() as u64;
        inner.file.seek(SeekFrom::End(0))?;
        // A dead process cannot finish its in-flight work. A retry receives a separate id.
        inner.interrupted = inner
            .jobs
            .values()
            .filter(|j| {
                !j.state.terminal() && !(j.kind == Kind::Install && j.state == State::Queued)
            })
            .map(|j| j.local_id.clone())
            .collect();
        let log = Arc::new(Self {
            path: path.clone(),
            _lock: lock,
            max_jobs,
            max_bytes,
            inner: Mutex::new(inner),
            summarizer: OnceLock::new(),
        });
        if let Err(error) = log.retry_interrupted(&mut log.inner.lock().unwrap()) {
            tracing::warn!(error = ?error.kind(), "The job log will retry interrupted transitions on a later write.");
        }
        registry.insert(path, Arc::downgrade(&log));
        Ok(log)
    }

    pub fn begin(
        self: &Arc<Self>,
        kind: Kind,
        route: Option<&str>,
        model: Option<&str>,
        activity: &str,
    ) -> io::Result<Guard> {
        let context = current();
        self.begin_with(kind, route, model, activity, context)
    }

    pub fn begin_with(
        self: &Arc<Self>,
        kind: Kind,
        route: Option<&str>,
        model: Option<&str>,
        activity: &str,
        context: Context,
    ) -> io::Result<Guard> {
        let summarize = !context.suppress_summary;
        let mut inner = self.inner.lock().unwrap();
        let _ = self.retry_interrupted(&mut inner);
        let now = crate::activity::now_ms();
        let local_id = inner.last.checked_add(1).ok_or_else(invalid)?.to_string();
        let summary = context.metadata.stamp.summary.clone().unwrap_or_default();
        let job = Job {
            id: format!("{}:{local_id}", inner.node),
            node: inner.node.clone(),
            local_id: local_id.clone(),
            kind,
            state: State::Queued,
            stamp: context.metadata.stamp,
            attribution: context.metadata.attribution,
            summary_source: if summary.is_empty() { "none" } else { "caller" }.into(),
            summary,
            route: route.map(|s| clean(s, 256)),
            model: model.map(|s| clean(s, 256)),
            activity: summary_line(activity),
            created_at: now,
            started_at: None,
            ended_at: None,
            duration_ms: None,
            updated_at: now,
            last_activity_at: None,
            activity_line: None,
            parent_id: context.parent_id,
            retry_of: None,
            retried_as: None,
            usage: None,
            exit_reason: None,
            compacted: false,
        };
        self.append(&mut inner, job)?;
        drop(inner);
        let guard = Guard {
            log: self.clone(),
            local_id,
            finished: false,
            suppress_summary: !summarize,
        };
        if summarize {
            self.summarize(&guard.local_id);
        }
        Ok(guard)
    }

    fn append(&self, inner: &mut Inner, mut job: Job) -> io::Result<()> {
        let recovering = inner.fault;
        if recovering {
            inner.restore_append_position()?;
            inner.fault = false;
        }
        job.activity_line = None;
        if !valid_job(&job) {
            return Err(invalid());
        }
        let seq = inner.last.checked_add(1).ok_or_else(invalid)?;
        let at = crate::activity::now_ms().max(job.updated_at);
        let event = Event {
            seq: seq.to_string(),
            at,
            job,
        };
        let mut bytes = serde_json::to_vec(&event)?;
        bytes.push(b'\n');
        let previous = inner.jobs.get(&event.job.local_id);
        let new_job = previous.is_none();
        let active = inner.active - u64::from(previous.is_some_and(|job| !job.state.terminal()))
            + u64::from(!event.job.state.terminal());
        if new_job {
            self.compact(inner, at)?;
        }
        let needed = bytes.len() as u64 + active * RESERVE;
        if (new_job && inner.jobs.len() >= self.max_jobs) || inner.bytes + needed > self.max_bytes {
            self.evict_history(inner, &event.job.local_id, new_job, needed)?;
        }
        if (new_job && inner.jobs.len() >= self.max_jobs) || inner.bytes + needed > self.max_bytes {
            let error = io::Error::other(if new_job {
                "The job log is full of active jobs."
            } else {
                "The job log has no space for this update."
            });
            if !inner.reported_full {
                tracing::error!("{error}");
                inner.reported_full = true;
            }
            return Err(error);
        }
        if let Err(e) = inner
            .file
            .write_all(&bytes)
            .and_then(|_| inner.file.sync_all())
        {
            if !recovering {
                tracing::error!(error = %e, "The job log could not append a record.");
            }
            inner.fault = true;
            let _ = inner.restore_append_position();
            return Err(e);
        }
        if recovering {
            tracing::info!("The job log recovered after an append failure.");
        }
        if new_job {
            inner.reported_full = false;
        }
        inner.active = active;
        inner.bytes += bytes.len() as u64;
        inner.last = seq;
        if event.job.state.terminal()
            || inner
                .jobs
                .get(&event.job.local_id)
                .is_some_and(|previous| previous.state != event.job.state)
        {
            inner.live.remove(&event.job.local_id);
        }
        inner
            .jobs
            .insert(event.job.local_id.clone(), event.job.clone());
        inner.events.push_back(event);
        Ok(())
    }

    pub fn patch(&self, id: &str, change: impl FnOnce(&mut Job)) -> io::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let _ = self.retry_interrupted(&mut inner);
        self.patch_locked(&mut inner, id, change)
    }

    fn patch_locked(
        &self,
        inner: &mut Inner,
        id: &str,
        change: impl FnOnce(&mut Job),
    ) -> io::Result<()> {
        let mut job = inner.jobs.get(id).cloned().ok_or_else(invalid)?;
        let previous = job.clone();
        change(&mut job);
        if job.id != previous.id
            || job.node != previous.node
            || job.local_id != previous.local_id
            || job.kind != previous.kind
            || job.created_at != previous.created_at
            || previous.started_at.is_some() && job.started_at != previous.started_at
            || previous.state.terminal()
                && (job.state != previous.state || job.ended_at != previous.ended_at)
            || previous.state != State::Queued && job.state == State::Queued
        {
            return Err(invalid());
        }
        if previous == job {
            return Ok(());
        }
        job.updated_at = crate::activity::now_ms().max(previous.updated_at);
        self.append(inner, job)
    }

    pub fn transition(&self, id: &str, state: State, reason: Option<&str>) -> io::Result<()> {
        self.patch(id, |job| Self::set_state(job, state, reason))
    }

    fn set_state(job: &mut Job, state: State, reason: Option<&str>) {
        if job.state.terminal() {
            return;
        }
        let now = crate::activity::now_ms().max(job.updated_at);
        job.state = state;
        if state == State::Running && job.started_at.is_none() {
            job.started_at = Some(now);
        }
        job.last_activity_at = Some(now);
        if state.terminal() {
            job.ended_at = Some(now);
            job.duration_ms = Some(now - job.started_at.unwrap_or(job.created_at));
            job.exit_reason = reason.map(|s| clean(s, 256));
        }
    }

    fn retry_interrupted(&self, inner: &mut Inner) -> io::Result<()> {
        while let Some(id) = inner.interrupted.pop_front() {
            if inner.jobs.contains_key(&id)
                && let Err(error) = self.patch_locked(inner, &id, |job| {
                    Self::set_state(job, State::Failed, Some("host_stopped"));
                })
            {
                inner.interrupted.push_back(id);
                if inner.fault && inner.restore_append_position().is_ok() {
                    inner.fault = false;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn progress(&self, id: &str, text: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut job) = inner.jobs.get(id).filter(|j| !j.state.terminal()).cloned() {
            inner.live.insert(id.into(), summary_line(text));
            let now = crate::activity::now_ms().max(job.updated_at);
            if job
                .last_activity_at
                .is_none_or(|at| now.saturating_sub(at) >= 1000)
            {
                let _ = self.retry_interrupted(&mut inner);
                if inner.jobs.get(id).is_none_or(|job| job.state.terminal()) {
                    return;
                }
                job.last_activity_at = Some(now);
                job.updated_at = now;
                if let Err(error) = self.append(&mut inner, job) {
                    warn_unavailable(&error);
                }
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<Job> {
        let inner = self.inner.lock().unwrap();
        let id = id.strip_prefix(&format!("{}:", inner.node)).unwrap_or(id);
        let mut job = inner.jobs.get(id)?.clone();
        if !job.state.terminal() {
            job.activity_line = inner.live.get(id).cloned();
        }
        Some(job)
    }

    pub fn context(&self, id: &str) -> Option<Context> {
        let job = self.get(id)?;
        let mut stamp = job.stamp;
        stamp.summary = None;
        Some(Context {
            metadata: Metadata {
                stamp,
                attribution: job.attribution,
            },
            parent_id: Some(job.id),
            suppress_summary: false,
        })
    }

    pub fn retry(self: &Arc<Self>, id: &str) -> io::Result<Guard> {
        let prior = self.get(id).ok_or_else(invalid)?;
        if !prior.state.terminal() {
            return Err(invalid());
        }
        let context = Context {
            metadata: Metadata {
                stamp: prior.stamp.clone(),
                attribution: prior.attribution.clone(),
            },
            parent_id: prior.parent_id.clone(),
            suppress_summary: false,
        };
        let guard = self.begin_with(
            prior.kind,
            prior.route.as_deref(),
            prior.model.as_deref(),
            &prior.activity,
            context,
        )?;
        let next = self.get(&guard.local_id).ok_or_else(invalid)?.id;
        self.patch(&guard.local_id, |job| job.retry_of = Some(prior.id))?;
        if let Err(error) = self.patch(id, |job| job.retried_as = Some(next))
            && self.get(id).is_some()
        {
            return Err(error);
        }
        Ok(guard)
    }

    pub fn page(&self, since: u64) -> Result<Page, PageError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.fault {
            return Err(PageError::Unavailable);
        }
        self.compact(&mut inner, crate::activity::now_ms())
            .map_err(|_| PageError::Unavailable)?;
        if since < inner.floor {
            return Err(PageError::Stale {
                oldest: inner.floor.to_string(),
            });
        }
        if since > inner.last {
            return Err(PageError::Future);
        }
        let mut page_bytes = 256;
        let events: Vec<_> = inner
            .events
            .iter()
            .skip_while(|e| cursor(&e.seq).unwrap() <= since)
            .take(1000)
            .cloned()
            .map(|mut event| {
                if !event.job.state.terminal() {
                    event.job.activity_line = inner.live.get(&event.job.local_id).cloned();
                }
                event
            })
            .take_while(|event| {
                page_bytes +=
                    serde_json::to_vec(event).map_or(usize::MAX / 2, |bytes| bytes.len() + 1);
                page_bytes <= 3 * 1024 * 1024
            })
            .collect();
        let next = events
            .last()
            .map_or_else(|| since.to_string(), |e| e.seq.clone());
        let more = cursor(&next).unwrap() < inner.last;
        Ok(Page {
            version: 1,
            node: inner.node.clone(),
            events,
            next,
            more,
        })
    }

    fn compact(&self, inner: &mut Inner, now: u64) -> io::Result<()> {
        let (last, interval) = match inner.compaction_failed_at {
            Some(failed_at) => (failed_at, MINUTE),
            None if inner.bytes >= self.max_bytes / 2 => (inner.compacted_at, MINUTE),
            None => (inner.compacted_at, DAY),
        };
        if now.saturating_sub(last) < interval {
            return Ok(());
        }
        let drop_count = inner
            .events
            .iter()
            .take_while(|e| now.saturating_sub(e.at) > RETAIN_EVENTS)
            .count();
        let mut expired: HashSet<_> = inner
            .jobs
            .values()
            .filter(|job| {
                job.ended_at
                    .is_some_and(|at| now.saturating_sub(at) > RETAIN_JOBS)
            })
            .map(|job| job.local_id.clone())
            .collect();
        // A retained event can still replay its snapshot, even after the job's end date ages out.
        for event in inner.events.iter().skip(drop_count) {
            if expired.is_empty() {
                break;
            }
            expired.remove(&event.job.local_id);
        }
        let result = if drop_count == 0 && expired.is_empty() {
            Ok(())
        } else {
            self.checkpoint()
                .and_then(|checkpoint| self.rewrite(inner, checkpoint, drop_count, &expired))
        };
        inner.compaction_failed_at = result.is_err().then_some(now);
        if result.is_ok() {
            inner.compacted_at = now;
        }
        result
    }

    fn evict_history(
        &self,
        inner: &mut Inner,
        pending_id: &str,
        new_job: bool,
        needed: u64,
    ) -> io::Result<()> {
        let remove_count = if new_job && inner.jobs.len() >= self.max_jobs {
            inner.jobs.len() - self.max_jobs * 9 / 10
        } else {
            0
        };
        let byte_pressure = inner.bytes + needed > self.max_bytes;
        if inner.active as usize == inner.jobs.len() && (!byte_pressure || inner.events.is_empty())
        {
            return Ok(());
        }
        let target = if byte_pressure {
            self.max_bytes * 9 / 10
        } else {
            self.max_bytes
        };
        let mut terminal: Vec<_> = inner
            .jobs
            .values()
            .filter(|job| job.local_id != pending_id)
            .filter_map(|job| Some((job.ended_at?, cursor(&job.local_id), job.local_id.as_str())))
            .collect();
        terminal.sort_unstable();

        let checkpoint = self.checkpoint()?;
        // The widest possible floor and one separator per job bound the replacement size.
        let mut bytes = serde_json::to_vec(&Checkpoint {
            version: 1,
            node: inner.node.clone(),
            floor: inner.last.to_string(),
            jobs: Vec::new(),
        })?
        .len() as u64
            + 1;
        let mut base_sizes = HashMap::new();
        for job in &checkpoint.jobs {
            let size = serde_json::to_vec(job)?.len() as u64 + 1;
            bytes += size;
            base_sizes.insert(job.local_id.as_str(), size);
        }
        let mut last_event = HashMap::new();
        let mut event_sizes = Vec::with_capacity(inner.events.len());
        for (index, event) in inner.events.iter().enumerate() {
            let size = serde_json::to_vec(event)?.len() as u64 + 1;
            bytes += size;
            event_sizes.push(size);
            last_event.insert(event.job.local_id.as_str(), index + 1);
        }

        let mut removed = HashSet::new();
        let mut drop_count = 0;
        for candidate in terminal.into_iter().map(Some).chain([None]) {
            if removed.len() >= remove_count && bytes + needed <= target {
                break;
            }
            let through = if let Some((_, _, id)) = candidate {
                removed.insert(id.to_string());
                bytes -= base_sizes.remove(id).unwrap_or(0);
                last_event.get(id).copied().unwrap_or(0)
            } else if bytes + needed > target {
                // An active job can keep its snapshot while its event history moves below the floor.
                inner.events.len()
            } else {
                break;
            };
            for (index, size) in event_sizes
                .iter()
                .enumerate()
                .take(through)
                .skip(drop_count)
            {
                let job = &inner.events[index].job;
                let id = job.local_id.as_str();
                bytes -= size;
                if !removed.contains(id) {
                    let size = serde_json::to_vec(job)?.len() as u64 + 1;
                    bytes += size;
                    bytes -= base_sizes.insert(id, size).unwrap_or(0);
                }
                drop_count = index + 1;
                if candidate.is_none() && bytes + needed <= target {
                    break;
                }
            }
        }
        if drop_count == 0 && removed.is_empty() {
            return Ok(());
        }
        self.rewrite(inner, checkpoint, drop_count, &removed)
    }

    fn checkpoint(&self) -> io::Result<Checkpoint> {
        let mut old = BufReader::new(File::open(&self.path)?);
        let mut bytes = Vec::new();
        old.read_until(b'\n', &mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn rewrite(
        &self,
        inner: &mut Inner,
        checkpoint: Checkpoint,
        drop_count: usize,
        removed: &HashSet<String>,
    ) -> io::Result<()> {
        let floor = if drop_count == 0 {
            inner.floor
        } else {
            cursor(&inner.events[drop_count - 1].seq).ok_or_else(invalid)?
        };
        // The checkpoint describes state at the new floor, before the retained events replay.
        let mut base = BTreeMap::new();
        for job in checkpoint.jobs {
            if !removed.contains(&job.local_id) {
                base.insert(job.local_id.clone(), job);
            }
        }
        for event in inner.events.iter().take(drop_count) {
            if !removed.contains(&event.job.local_id) {
                base.insert(event.job.local_id.clone(), event.job.clone());
            }
        }
        let tmp = self.path.with_extension("tmp");
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&tmp)?;
        let mut replacement = BufWriter::new(file);
        serde_json::to_writer(
            &mut replacement,
            &Checkpoint {
                version: 1,
                node: inner.node.clone(),
                floor: floor.to_string(),
                jobs: base.into_values().collect(),
            },
        )?;
        replacement.write_all(b"\n")?;
        for event in inner.events.iter().skip(drop_count) {
            serde_json::to_writer(&mut replacement, event)?;
            replacement.write_all(b"\n")?;
        }
        let replacement = replacement.into_inner()?;
        let length = replacement.metadata()?.len();
        if length > self.max_bytes {
            return Err(invalid());
        }
        replacement.sync_all()?;
        std::fs::rename(&tmp, &self.path)?;
        inner.file = replacement;
        inner.bytes = length;
        inner.floor = floor;
        inner.events.drain(..drop_count);
        for id in removed {
            inner.jobs.remove(id);
            inner.live.remove(id);
        }
        Ok(())
    }

    pub fn attach(&self, manager: &Arc<crate::manager::Manager>) {
        let _ = self.summarizer.set(Arc::downgrade(manager));
    }

    fn summarize(self: &Arc<Self>, id: &str) {
        let Some(job) = self.get(id).filter(|j| j.summary_source == "none") else {
            return;
        };
        let Some(manager) = self.summarizer.get().and_then(Weak::upgrade) else {
            return;
        };
        // An eviction must not reload the model it just released.
        let candidates: Vec<_> = manager
            .candidates("summarize")
            .into_iter()
            .filter(|candidate| !candidate.contains('@'))
            .filter(|candidate| {
                job.kind != Kind::ModelEvict
                    || manager.is_loaded(candidate)
                        && job.model.as_deref() != Some(candidate.as_str())
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let log = self.clone();
        tokio::spawn(async move {
            let id = job.local_id.clone();
            let description = format!(
                "{:?}, route {}, model {}, activity {}",
                job.kind,
                job.route.as_deref().unwrap_or("none"),
                job.model.as_deref().unwrap_or("none"),
                job.activity
            );
            let mut metadata = Metadata::service();
            metadata.stamp.summary = Some("The node is summarizing job metadata.".into());
            let context = Context {
                metadata,
                parent_id: Some(job.id),
                suppress_summary: true,
            };
            let work = CONTEXT.scope(context, async {
                let mut request = log.begin(Kind::LlmRequest, Some("/v1/chat/completions"), Some("summarize"), "summarize")?;
                request.running()?;
                let result = async {
                    for candidate in candidates {
                        let Ok(lease) = manager.ensure_loaded(&candidate, cogitator_core::keys::Class::Low).await else { continue };
                        log.patch(&request.local_id, |job| job.model = Some(metadata_line(&candidate)))?;
                        let response = manager.http().post(format!("http://127.0.0.1:{}/v1/chat/completions", lease.port))
                            .header(crate::fleet::VIA_HEADER, "job-summary")
                            .header("x-augur-summary", "The%20node%20is%20summarizing%20job%20metadata.")
                            .json(&serde_json::json!({"model": manager.upstream_model(lease.id()).unwrap_or(candidate), "stream": false, "max_tokens": 48, "messages": [
                                {"role": "system", "content": "The reply must contain only one short ASCII sentence explaining this job's operation."},
                                {"role": "user", "content": description}
                            ]})).send().await.map_err(io::Error::other)?.error_for_status().map_err(io::Error::other)?;
                        let value: serde_json::Value = response.json().await.map_err(io::Error::other)?;
                        let mut usage = UsageReader::default();
                        usage.push(&serde_json::to_vec(&value)?, &log, &request.local_id);
                        usage.finish(&log, &request.local_id);
                        return Ok::<_, io::Error>(value["choices"][0]["message"]["content"].as_str().map(String::from));
                    }
                    Ok(None)
                }.await;
                let succeeded = matches!(&result, Ok(Some(text)) if !text.trim().is_empty());
                request.finish(if succeeded { State::Done } else { State::Failed }, if succeeded { "completed" } else { "summary_failed" })?;
                result
            });
            fill_summary(&log, &id, work).await;
        });
    }
}

async fn fill_summary(
    log: &JobLog,
    id: &str,
    work: impl std::future::Future<Output = io::Result<Option<String>>>,
) {
    if let Ok(Ok(Some(text))) =
        tokio::time::timeout(std::time::Duration::from_millis(750), work).await
    {
        let summary = summary_line(&text);
        if !summary.is_empty()
            && let Err(error) = log.patch(id, |job| {
                if job.summary_source == "none" && !job.compacted {
                    job.summary = summary;
                    job.summary_source = "local-model".into();
                }
            })
        {
            warn_unavailable(&error);
        }
    }
}

#[derive(Debug)]
pub enum PageError {
    Stale { oldest: String },
    Future,
    Unavailable,
}

fn clean(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| *c > '\u{1f}' && *c != '\u{7f}')
        .scan(0, |units, c| {
            *units += c.len_utf16();
            (*units <= max).then_some(c)
        })
        .collect()
}

pub fn metadata_line(text: &str) -> String {
    clean(text, 256)
}

fn valid_job(job: &Job) -> bool {
    let stamp = &job.stamp;
    valid_id(&job.node)
        && valid_id(&job.local_id)
        && job.id == format!("{}:{}", job.node, job.local_id)
        && job.summary == summary_line(&job.summary)
        && matches!(
            job.summary_source.as_str(),
            "caller" | "local-model" | "none"
        )
        && (job.summary_source == "none") == job.summary.is_empty()
        && job
            .route
            .iter()
            .chain(job.model.iter())
            .chain(job.exit_reason.iter())
            .all(|s| line(s, 256))
        && line(&job.activity, 120)
        && job.started_at.is_none_or(|at| at >= job.created_at)
        && job
            .ended_at
            .is_none_or(|at| at >= job.started_at.unwrap_or(job.created_at))
        && job.state.terminal() == job.ended_at.is_some()
        && job.duration_ms
            == job
                .ended_at
                .map(|at| at.saturating_sub(job.started_at.unwrap_or(job.created_at)))
        && job
            .parent_id
            .iter()
            .chain(job.retry_of.iter())
            .chain(job.retried_as.iter())
            .all(|id| {
                id != &job.id
                    && id
                        .split_once(':')
                        .is_some_and(|(n, l)| valid_id(n) && valid_id(l))
            })
        && job
            .activity_line
            .as_ref()
            .is_none_or(|s| s == &summary_line(s))
        && stamp
            .session_id
            .iter()
            .chain(stamp.session_title.iter())
            .chain(stamp.origin_label.iter())
            .chain(stamp.host.iter())
            .all(|s| line(s, 256))
        && stamp.origin.as_ref().is_none_or(|s| origin(s))
        && stamp
            .pid
            .iter()
            .chain(stamp.parent_pid.iter())
            .all(|n| *n > 0 && *n <= SAFE_INTEGER)
        && stamp.summary.as_ref().is_none_or(|s| s == &summary_line(s))
        && job.usage.as_ref().is_none_or(|u| {
            u.source == "reported" && u.cost_usd.is_none_or(|c| c.is_finite() && c >= 0.0)
        })
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub metadata: Metadata,
    pub parent_id: Option<String>,
    pub suppress_summary: bool,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            metadata: Metadata::service(),
            parent_id: None,
            suppress_summary: false,
        }
    }
}

tokio::task_local! {
    pub static CONTEXT: Context;
}

pub fn current() -> Context {
    CONTEXT.try_with(Clone::clone).unwrap_or_default()
}

pub struct Guard {
    pub log: Arc<JobLog>,
    pub local_id: String,
    finished: bool,
    suppress_summary: bool,
}

impl Guard {
    pub fn context(&self) -> Context {
        let Some(mut context) = self.log.context(&self.local_id) else {
            return Context {
                metadata: Metadata::default(),
                parent_id: None,
                suppress_summary: self.suppress_summary,
            };
        };
        context.suppress_summary = self.suppress_summary;
        context
    }

    pub fn running(&self) -> io::Result<()> {
        self.log.transition(&self.local_id, State::Running, None)
    }

    pub fn finish(&mut self, state: State, reason: &str) -> io::Result<()> {
        if !state.terminal() {
            return Err(invalid());
        }
        if self.finished {
            return Ok(());
        }
        self.log.transition(&self.local_id, state, Some(reason))?;
        self.finished = true;
        Ok(())
    }

    pub fn detach(mut self) -> String {
        self.finished = true;
        self.local_id.clone()
    }
}

#[derive(Default)]
pub struct UsageReader {
    bytes: Vec<u8>,
    oversized: bool,
}

impl UsageReader {
    pub fn push(&mut self, bytes: &[u8], log: &JobLog, id: &str) {
        for &byte in bytes {
            if byte == b'\n'
                && (self.oversized
                    || self.bytes.starts_with(b"data:")
                    || self.bytes.starts_with(b":")
                    || self.bytes.starts_with(b"event:")
                    || self.bytes.starts_with(b"id:"))
            {
                if !self.oversized && self.bytes.starts_with(b"data:") {
                    self.record(log, id, &self.bytes[5..]);
                }
                self.bytes.clear();
                self.oversized = false;
            } else if self.bytes.is_empty() && matches!(byte, b'\n' | b'\r') {
                continue;
            } else if self.bytes.len() < 4 * 1024 * 1024 && !self.oversized {
                self.bytes.push(byte);
            } else {
                self.bytes.clear();
                self.oversized = true;
            }
        }
    }

    pub fn finish(&self, log: &JobLog, id: &str) {
        if !self.oversized {
            self.record(
                log,
                id,
                self.bytes.strip_prefix(b"data:").unwrap_or(&self.bytes),
            );
        }
    }

    fn record(&self, log: &JobLog, id: &str, bytes: &[u8]) {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return;
        };
        let usage = &value["usage"];
        let Some(input) = usage["prompt_tokens"]
            .as_u64()
            .or_else(|| usage["input_tokens"].as_u64())
        else {
            return;
        };
        let Some(output) = usage["completion_tokens"]
            .as_u64()
            .or_else(|| usage["output_tokens"].as_u64())
            .or_else(|| usage["total_tokens"].as_u64()?.checked_sub(input))
        else {
            return;
        };
        let usage = Usage {
            input_tokens: input,
            output_tokens: output,
            cached_read_tokens: usage["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| usage["input_tokens_details"]["cached_tokens"].as_u64()),
            reasoning_tokens: usage["completion_tokens_details"]["reasoning_tokens"]
                .as_u64()
                .or_else(|| usage["output_tokens_details"]["reasoning_tokens"].as_u64()),
            cost_usd: usage["cost_usd"]
                .as_f64()
                .filter(|c| c.is_finite() && *c >= 0.0),
            source: "reported".into(),
        };
        if let Err(error) = log.patch(id, |job| job.usage = Some(usage)) {
            warn_unavailable(&error);
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.finished
            && let Err(error) =
                self.log
                    .transition(&self.local_id, State::Canceled, Some("interrupted"))
        {
            warn_unavailable(&error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn log() -> (tempfile::TempDir, Arc<JobLog>) {
        let dir = tempfile::tempdir().unwrap();
        let log = JobLog::open(dir.path()).unwrap();
        (dir, log)
    }

    fn begin(log: &Arc<JobLog>, kind: Kind) -> Guard {
        log.begin(
            kind,
            Some("/v1/chat/completions"),
            Some("test-model"),
            "test operation",
        )
        .unwrap()
    }

    #[test]
    fn cursors_accept_only_canonical_unsigned_64_bit_decimals() {
        for text in ["0", "1", "18446744073709551615"] {
            assert!(cursor(text).is_some());
        }
        for text in [
            "",
            "00",
            "01",
            "-1",
            "+1",
            " 1",
            "1.0",
            "1e1",
            "18446744073709551616",
        ] {
            assert!(cursor(text).is_none());
        }
    }

    #[test]
    fn pages_are_contiguous_bounded_and_resume_without_duplicates() {
        let (_dir, log) = log();
        for _ in 0..340 {
            let mut job = begin(&log, Kind::LlmRequest);
            job.running().unwrap();
            job.finish(State::Done, "completed").unwrap();
        }
        let first = log.page(0).unwrap();
        assert_eq!(first.events.len(), 1000);
        assert_eq!(first.next, "1000");
        assert!(first.more);
        assert!(
            first
                .events
                .iter()
                .enumerate()
                .all(|(i, event)| event.seq == (i + 1).to_string())
        );
        let second = log.page(1000).unwrap();
        assert_eq!(second.events.len(), 20);
        assert_eq!(second.events[0].seq, "1001");
        assert_eq!(second.next, "1020");
        assert!(!second.more);
        let empty = log.page(1020).unwrap();
        assert!(empty.events.is_empty());
        assert_eq!(empty.next, "1020");
        assert!(!empty.more);
        assert!(matches!(log.page(1021), Err(PageError::Future)));
    }

    #[test]
    fn every_kind_records_queued_running_stalled_and_terminal_snapshots() {
        let (_dir, log) = log();
        for kind in [
            Kind::MediaJob,
            Kind::LlmRequest,
            Kind::ModelLoad,
            Kind::ModelEvict,
            Kind::Install,
            Kind::Download,
        ] {
            for terminal in [State::Done, State::Failed, State::Canceled] {
                let mut job = begin(&log, kind);
                let id = job.local_id.clone();
                assert_eq!(log.get(&id).unwrap().state, State::Queued);
                job.running().unwrap();
                log.transition(&id, State::Stalled, None).unwrap();
                job.running().unwrap();
                job.finish(terminal, "exit_metadata").unwrap();
                let snapshot = log.get(&id).unwrap();
                assert_eq!(snapshot.kind, kind);
                assert_eq!(snapshot.state, terminal);
                assert!(snapshot.started_at.is_some());
                assert_eq!(
                    snapshot.duration_ms,
                    Some(snapshot.ended_at.unwrap() - snapshot.started_at.unwrap())
                );
                assert_eq!(snapshot.exit_reason.as_deref(), Some("exit_metadata"));
                assert!(log.patch(&id, |job| job.state = State::Running).is_err());
            }
        }
        assert!(contract_page(
            &serde_json::to_value(log.page(0).unwrap()).unwrap()
        ));
    }

    #[test]
    fn restart_preserves_identity_events_ids_and_marks_interrupted_work() {
        let (dir, log) = log();
        let mut done = begin(&log, Kind::Download);
        done.running().unwrap();
        done.finish(State::Done, "downloaded").unwrap();
        let finished_id = done.local_id.clone();
        drop(done);
        let active = begin(&log, Kind::MediaJob);
        active.running().unwrap();
        let id = active.detach();
        let pending = begin(&log, Kind::Install).detach();
        let before = log.page(0).unwrap();
        let bytes = std::fs::read(&log.path).unwrap();
        let tmp = log.path.with_extension("tmp");
        std::fs::write(&tmp, b"partial rewrite").unwrap();
        drop(log);
        let log = JobLog::open(dir.path()).unwrap();
        assert!(!tmp.exists());
        let after = log.page(0).unwrap();
        assert_eq!(before.node, after.node);
        assert_eq!(
            &serde_json::to_vec(&after.events[..before.events.len()]).unwrap(),
            &serde_json::to_vec(&before.events).unwrap()
        );
        assert_eq!(
            log.get(&id).unwrap().exit_reason.as_deref(),
            Some("host_stopped")
        );
        assert_eq!(log.get(&pending).unwrap().state, State::Queued);
        assert_eq!(log.get(&finished_id).unwrap().state, State::Done);
        assert!(std::fs::read(&log.path).unwrap().starts_with(&bytes));
        let next = begin(&log, Kind::MediaJob);
        assert!(cursor(&next.local_id).unwrap() > cursor(&after.next).unwrap());
    }

    #[test]
    fn a_failed_interrupted_transition_is_retried_on_a_later_write() {
        let (dir, log) = log();
        for _ in 0..12 {
            let mut job = begin(&log, Kind::Download);
            job.finish(State::Done, "completed").unwrap();
        }
        let pending = begin(&log, Kind::Install).detach();
        let interrupted = begin(&log, Kind::Download);
        interrupted.running().unwrap();
        let interrupted = interrupted.detach();
        let limit = log.inner.lock().unwrap().bytes + RESERVE;
        let tmp = log.path.with_extension("tmp");
        drop(log);

        std::fs::create_dir(&tmp).unwrap();
        let log = JobLog::open_with_limits(dir.path(), MAX_JOBS, limit).unwrap();
        assert_eq!(log.get(&interrupted).unwrap().state, State::Running);
        assert!(log.page(0).is_ok());
        std::fs::remove_dir(&tmp).unwrap();

        log.transition(&pending, State::Running, None).unwrap();
        let stopped = log.get(&interrupted).unwrap();
        assert_eq!(stopped.state, State::Failed);
        assert_eq!(stopped.exit_reason.as_deref(), Some("host_stopped"));
    }

    #[test]
    fn retries_get_new_qualified_ids_and_keep_the_original_parent() {
        let (_dir, log) = log();
        let mut prior = begin(&log, Kind::MediaJob);
        prior.finish(State::Failed, "failed").unwrap();
        let next = log.retry(&prior.local_id).unwrap();
        let original = log.get(&prior.local_id).unwrap();
        let retried = log.get(&next.local_id).unwrap();
        assert_ne!(original.id, retried.id);
        assert_eq!(original.retried_as.as_deref(), Some(retried.id.as_str()));
        assert_eq!(retried.retry_of.as_deref(), Some(original.id.as_str()));
        assert_eq!(retried.parent_id, original.parent_id);
    }

    #[test]
    fn a_torn_final_append_is_removed_but_complete_corruption_is_rejected() {
        let (dir, log) = log();
        let mut job = begin(&log, Kind::ModelLoad);
        job.finish(State::Done, "loaded").unwrap();
        drop(job);
        let before = log.page(0).unwrap().next;
        let path = log.path.clone();
        drop(log);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"seq\":")
            .unwrap();
        let log = JobLog::open(dir.path()).unwrap();
        assert_eq!(log.page(0).unwrap().next, before);
        drop(log);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"corruption\n")
            .unwrap();
        assert!(JobLog::open(dir.path()).is_err());
    }

    #[test]
    fn retention_keeps_unseen_events_for_seven_days_and_reports_stale_cursors() {
        let (dir, log) = log();
        let mut first = begin(&log, Kind::Download);
        first.finish(State::Done, "downloaded").unwrap();
        drop(first);
        let mut second = begin(&log, Kind::Download);
        second.finish(State::Done, "downloaded").unwrap();
        drop(second);
        let now = crate::activity::now_ms();
        {
            let mut inner = log.inner.lock().unwrap();
            inner.compacted_at = 0;
            inner.events[0].at = now - RETAIN_EVENTS - 1;
            inner.events[1].at = now - RETAIN_EVENTS - 1;
            inner.events[2].at = now - RETAIN_EVENTS + DAY;
            log.compact(&mut inner, now).unwrap();
        }
        assert!(matches!(log.page(0), Err(PageError::Stale { oldest }) if oldest == "2"));
        let page = log.page(2).unwrap();
        assert_eq!(page.events[0].seq, "3");
        assert_eq!(page.next, "4");
        let node = page.node;
        drop(log);
        let log = JobLog::open(dir.path()).unwrap();
        assert_eq!(log.page(2).unwrap().node, node);
        assert!(matches!(log.page(1), Err(PageError::Stale { .. })));
    }

    #[test]
    fn old_terminal_snapshots_expire_but_active_jobs_and_ids_survive_compaction() {
        let (_dir, log) = log();
        let mut old = begin(&log, Kind::Download);
        let old_id = old.local_id.clone();
        old.finish(State::Done, "done").unwrap();
        let active_id = begin(&log, Kind::Install).detach();
        let now = crate::activity::now_ms();
        {
            let mut inner = log.inner.lock().unwrap();
            inner.compacted_at = 0;
            for event in &mut inner.events {
                event.at = now - RETAIN_JOBS - 1;
                if event.job.local_id == old_id && event.job.state.terminal() {
                    event.job.ended_at = Some(now - RETAIN_JOBS - 1);
                }
            }
            inner.jobs.get_mut(&old_id).unwrap().ended_at = Some(now - RETAIN_JOBS - 1);
            log.compact(&mut inner, now).unwrap();
        }
        assert!(log.get(&old_id).is_none());
        assert_eq!(log.get(&active_id).unwrap().state, State::Queued);
        assert!(
            cursor(&begin(&log, Kind::Download).local_id).unwrap() > cursor(&active_id).unwrap()
        );
    }

    #[test]
    fn a_quiet_checkpoint_expires_terminal_jobs_without_new_events() {
        let (dir, log) = log();
        let mut job = begin(&log, Kind::Download);
        job.finish(State::Done, "downloaded").unwrap();
        let id = job.local_id.clone();
        drop(job);
        let now = crate::activity::now_ms();
        {
            let mut inner = log.inner.lock().unwrap();
            inner.compacted_at = 0;
            for event in &mut inner.events {
                event.at = now - RETAIN_EVENTS - 1;
            }
            log.compact(&mut inner, now).unwrap();
            assert!(inner.events.is_empty());
            assert!(inner.jobs.contains_key(&id));
            log.compact(&mut inner, now + RETAIN_JOBS + DAY).unwrap();
            assert!(!inner.jobs.contains_key(&id));
        }
        drop(log);
        let log = JobLog::open(dir.path()).unwrap();
        assert!(log.get(&id).is_none());
        assert_eq!(log.page(2).unwrap().next, "2");
    }

    #[test]
    fn count_pressure_evicts_by_end_time_and_replays_the_retained_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let log = JobLog::open_with_limits(dir.path(), 10, MAX_BYTES).unwrap();
        let active = begin(&log, Kind::Install).detach();
        let recent = begin(&log, Kind::Download).detach();
        let mut oldest = begin(&log, Kind::Download);
        oldest.finish(State::Done, "completed").unwrap();
        let end = log.get(&oldest.local_id).unwrap().ended_at.unwrap() + 1;
        let floor = cursor(&log.page(0).unwrap().next).unwrap();
        let oldest = oldest.detach();
        log.patch(&recent, |job| {
            job.state = State::Done;
            job.ended_at = Some(end);
            job.duration_ms = Some(end - job.created_at);
        })
        .unwrap();
        for _ in 0..7 {
            let mut job = begin(&log, Kind::Download);
            job.finish(State::Done, "completed").unwrap();
        }
        let next = begin(&log, Kind::Install).detach();
        assert_eq!(log.inner.lock().unwrap().jobs.len(), 10);
        assert!(log.get(&oldest).is_none());
        assert_eq!(log.get(&active).unwrap().state, State::Queued);
        assert_eq!(log.get(&recent).unwrap().state, State::Done);
        assert!(
            matches!(log.page(floor - 1), Err(PageError::Stale { oldest }) if oldest == floor.to_string())
        );
        let page = log.page(floor).unwrap();
        assert_eq!(page.next, next);
        assert_eq!(page.events[0].seq, (floor + 1).to_string());

        drop(log);
        let log = JobLog::open(dir.path()).unwrap();
        assert!(
            matches!(log.page(floor - 1), Err(PageError::Stale { oldest }) if oldest == floor.to_string())
        );
        assert_eq!(log.get(&active).unwrap().state, State::Queued);
        assert_eq!(log.get(&recent).unwrap().state, State::Done);
        assert!(log.get(&oldest).is_none());
        assert_eq!(
            serde_json::to_vec(&log.page(floor).unwrap()).unwrap(),
            serde_json::to_vec(&page).unwrap()
        );
    }

    #[test]
    fn an_active_job_limit_preserves_the_cursor_until_a_job_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let log = JobLog::open_with_limits(dir.path(), 2, MAX_BYTES).unwrap();
        let active = begin(&log, Kind::Install).detach();
        let mut finishing = begin(&log, Kind::Install);
        let before = log.page(0).unwrap().next;
        let error = log
            .begin(Kind::Download, None, None, "download")
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "The job log is full of active jobs.");
        assert_eq!(log.page(0).unwrap().next, before);
        finishing.finish(State::Done, "completed").unwrap();
        let next = begin(&log, Kind::Install);
        assert!(log.get(&finishing.local_id).is_none());
        let context = finishing.context();
        assert_eq!(context.metadata.stamp, Stamp::default());
        assert!(context.parent_id.is_none());
        assert_eq!(log.get(&active).unwrap().state, State::Queued);
        assert_eq!(log.get(&next.local_id).unwrap().state, State::Queued);
    }

    #[test]
    fn byte_pressure_clears_history_and_keeps_space_for_active_jobs() {
        let (dir, log) = log();
        let active = begin(&log, Kind::Install).detach();
        let finished: Vec<_> = (0..12)
            .map(|_| {
                let mut job = begin(&log, Kind::Download);
                job.finish(State::Done, "completed").unwrap();
                job.detach()
            })
            .collect();
        let limit = log.inner.lock().unwrap().bytes + 2 * RESERVE;
        drop(log);
        let log = JobLog::open_with_limits(dir.path(), MAX_JOBS, limit).unwrap();
        let next = begin(&log, Kind::Install).detach();
        assert!(log.get(&finished[0]).is_none());
        assert!(log.get(finished.last().unwrap()).is_some());
        assert_eq!(log.get(&active).unwrap().state, State::Queued);
        assert!(log.inner.lock().unwrap().bytes + 2 * RESERVE <= limit * 9 / 10);
        drop(log);

        let log = JobLog::open_with_limits(dir.path(), MAX_JOBS, limit).unwrap();
        assert!(matches!(log.page(0), Err(PageError::Stale { .. })));
        assert_eq!(log.get(&active).unwrap().state, State::Queued);
        assert_eq!(log.get(&next).unwrap().state, State::Queued);
    }

    #[test]
    fn compaction_scans_at_most_once_a_minute_above_half_the_byte_limit() {
        let dir = tempfile::tempdir().unwrap();
        let log = JobLog::open_with_limits(dir.path(), MAX_JOBS, 32 * 1024).unwrap();
        while log.inner.lock().unwrap().bytes < log.max_bytes / 2 {
            let mut job = begin(&log, Kind::Download);
            job.finish(State::Done, "completed").unwrap();
        }
        let now = crate::activity::now_ms();
        let mut inner = log.inner.lock().unwrap();
        inner.compacted_at = 0;
        log.compact(&mut inner, now).unwrap();
        assert_eq!(inner.compacted_at, now);
        assert_eq!(inner.floor, 0);
        inner.events[0].at = now - RETAIN_EVENTS - 1;
        log.compact(&mut inner, now + MINUTE - 1).unwrap();
        assert_eq!(inner.compacted_at, now);
        assert_eq!(inner.floor, 0);
        log.compact(&mut inner, now + MINUTE).unwrap();
        assert_eq!(inner.compacted_at, now + MINUTE);
        assert_eq!(inner.floor, 1);
    }

    #[test]
    fn failed_retention_compaction_retries_after_a_minute_below_half_the_limit() {
        let (_dir, log) = log();
        let mut job = begin(&log, Kind::Download);
        job.finish(State::Done, "completed").unwrap();
        let tmp = log.path.with_extension("tmp");
        std::fs::create_dir(&tmp).unwrap();

        let mut inner = log.inner.lock().unwrap();
        let previous = inner.compacted_at;
        let now = previous + DAY;
        assert!(inner.bytes < log.max_bytes / 2);
        inner.events[0].at = now - RETAIN_EVENTS - 1;
        assert!(log.compact(&mut inner, now).is_err());
        assert_eq!(inner.compacted_at, previous);
        assert_eq!(inner.floor, 0);
        std::fs::remove_dir(&tmp).unwrap();

        log.compact(&mut inner, now + MINUTE - 1).unwrap();
        assert_eq!(inner.floor, 0);
        log.compact(&mut inner, now + MINUTE).unwrap();
        assert_eq!(inner.compacted_at, now + MINUTE);
        assert_eq!(inner.floor, 1);
    }

    #[test]
    fn a_log_with_sixty_thousand_finished_jobs_accepts_new_work() {
        let (dir, log) = log();
        let mut job = begin(&log, Kind::Download);
        job.finish(State::Done, "completed").unwrap();
        let template = log.get(&job.local_id).unwrap();
        let path = log.path.clone();
        drop(job);
        drop(log);

        let start = crate::activity::now_ms() - 60_001;
        let snapshot = |seq: u64| {
            let mut job = template.clone();
            let at = start + seq;
            job.local_id = seq.to_string();
            job.id = format!("{}:{}", job.node, job.local_id);
            job.created_at = at;
            job.ended_at = Some(at);
            job.duration_ms = Some(0);
            job.updated_at = at;
            job.last_activity_at = Some(at);
            job
        };
        let mut file = BufWriter::new(File::create(path).unwrap());
        serde_json::to_writer(
            &mut file,
            &Checkpoint {
                version: 1,
                node: template.node.clone(),
                floor: "10000".into(),
                jobs: (1..=10_000).map(snapshot).collect(),
            },
        )
        .unwrap();
        file.write_all(b"\n").unwrap();
        for seq in 10_001..=60_000 {
            serde_json::to_writer(
                &mut file,
                &Event {
                    seq: seq.to_string(),
                    at: start + seq,
                    job: snapshot(seq),
                },
            )
            .unwrap();
            file.write_all(b"\n").unwrap();
        }
        file.into_inner().unwrap().sync_all().unwrap();

        let log = JobLog::open(dir.path()).unwrap();
        assert_eq!(log.inner.lock().unwrap().jobs.len(), 60_000);
        let next = begin(&log, Kind::Install).detach();
        assert_eq!(next, "60001");
        assert_eq!(log.inner.lock().unwrap().jobs.len(), 45_001);
        assert!(log.get("15000").is_none());
        assert!(log.get("15001").is_some());
        assert!(matches!(log.page(10_000), Err(PageError::Stale { oldest }) if oldest == "15000"));
    }

    #[test]
    fn a_failed_write_can_recover_on_the_next_begin_or_update() {
        for recover_with_begin in [false, true] {
            let (dir, log) = log();
            let id = begin(&log, Kind::Install).detach();
            let before = log.inner.lock().unwrap().last;
            let writable = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&log.path)
                .unwrap();
            log.inner.lock().unwrap().file = File::open(&log.path).unwrap();
            assert!(log.transition(&id, State::Running, None).is_err());
            assert!(log.begin(Kind::Install, None, None, "install").is_err());
            assert_eq!(log.inner.lock().unwrap().last, before);
            assert!(matches!(log.page(0), Err(PageError::Unavailable)));

            OpenOptions::new()
                .append(true)
                .open(&log.path)
                .unwrap()
                .write_all(b"{\"seq\":")
                .unwrap();
            log.inner.lock().unwrap().file = writable;
            if recover_with_begin {
                begin(&log, Kind::Install).detach();
            } else {
                log.patch(&id, |job| job.model = Some("updated-model".into()))
                    .unwrap();
            }
            assert!(!log.inner.lock().unwrap().fault);
            let page = log.page(before).unwrap();
            assert_eq!(page.events.len(), 1);
            assert_eq!(page.next, (before + 1).to_string());
            drop(log);
            let log = JobLog::open(dir.path()).unwrap();
            assert_eq!(log.page(before).unwrap().next, page.next);
        }
    }

    #[test]
    fn stamp_headers_decode_once_and_stamp_each_claimed_group() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("X-Augur-Session", "run%2520one"),
            ("X-Augur-Session-Title", "Title%20one"),
            ("X-Augur-Origin", "hermes"),
            ("X-Augur-Origin-Label", "Hermes%20desktop"),
            ("X-Augur-Pid", "123"),
            ("X-Augur-Parent-Pid", "12"),
            ("X-Augur-Host", "my%20host"),
            ("X-Augur-Summary", "Hello%0Aworld%20%F0%9F%98%80"),
        ] {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        let metadata = Metadata::from_headers(&headers, Some("192.0.2.1:9000".parse().unwrap()));
        assert_eq!(metadata.stamp.session_id.as_deref(), Some("run%20one"));
        assert_eq!(metadata.stamp.summary.as_deref(), Some("Hello world"));
        assert_eq!(metadata.stamp.pid, Some(123));
        assert_eq!(
            metadata.attribution,
            Attribution {
                session: Source::Stamped,
                origin: Source::Stamped,
                process: Source::Stamped,
                host: Source::Stamped
            }
        );
    }

    #[test]
    fn a_summary_truncated_at_a_word_boundary_remains_valid() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-augur-summary",
            format!("{}%20tail", "a".repeat(119)).parse().unwrap(),
        );
        let metadata = Metadata::from_headers(&headers, None);
        assert_eq!(
            metadata.stamp.summary.as_deref(),
            Some("a".repeat(119).as_str())
        );
        let (_dir, log) = log();
        let job = log
            .begin_with(
                Kind::LlmRequest,
                None,
                None,
                "chat",
                Context {
                    metadata,
                    ..Context::default()
                },
            )
            .unwrap();
        assert!(contract_page(
            &serde_json::to_value(log.page(0).unwrap()).unwrap()
        ));
        assert_eq!(log.get(&job.local_id).unwrap().summary_source, "caller");
    }

    #[test]
    fn malformed_or_duplicate_stamps_are_unknown_and_do_not_reject_work() {
        for (name, value) in [
            ("x-augur-session", "%GG"),
            ("x-augur-host", "%FF"),
            ("x-augur-session", "bad%00text"),
            ("x-augur-pid", "0"),
            ("x-augur-pid", "9007199254740992"),
            ("x-augur-origin", "invalid"),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::HeaderName::from_static(name),
                value.parse().unwrap(),
            );
            headers.insert("user-agent", "Hermes".parse().unwrap());
            assert_eq!(
                Metadata::from_headers(&headers, Some("192.0.2.1:1".parse().unwrap())).attribution,
                Attribution::default()
            );
        }
        let mut headers = HeaderMap::new();
        headers.append("x-augur-session", "one".parse().unwrap());
        headers.append("x-augur-session", "two".parse().unwrap());
        assert_eq!(
            Metadata::from_headers(&headers, None).stamp,
            Stamp::default()
        );
    }

    #[test]
    fn remote_fallback_uses_the_socket_and_user_agent_without_guessing_a_session() {
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", "Hermes/1".parse().unwrap());
        headers.insert("x-forwarded-for", "203.0.113.1".parse().unwrap());
        let metadata = Metadata::from_headers(&headers, Some("192.0.2.50:5000".parse().unwrap()));
        assert_eq!(metadata.stamp.host.as_deref(), Some("192.0.2.50"));
        assert_eq!(metadata.stamp.origin.as_deref(), Some("hermes"));
        assert_eq!(metadata.attribution.host, Source::Inferred);
        assert_eq!(metadata.attribution.origin, Source::Inferred);
        assert_eq!(metadata.attribution.process, Source::Unknown);
        assert_eq!(metadata.attribution.session, Source::Unknown);
        headers.insert("x-augur-origin-label", "explicit".parse().unwrap());
        let partial = Metadata::from_headers(&headers, None);
        assert_eq!(partial.attribution.origin, Source::Stamped);
        assert_eq!(partial.stamp.origin, None);
    }

    #[cfg(windows)]
    #[test]
    fn local_fallback_finds_the_process_owning_a_real_tcp_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_accepted, peer) = listener.accept().unwrap();
        let metadata = Metadata::from_headers(&HeaderMap::new(), Some(peer));
        assert_eq!(metadata.stamp.pid, Some(std::process::id() as u64));
        assert_eq!(metadata.attribution.process, Source::Inferred);
        drop(socket);
    }

    #[cfg(windows)]
    #[test]
    fn local_fallback_finds_an_ipv6_loopback_process() {
        let listener = std::net::TcpListener::bind("[::1]:0").unwrap();
        let socket = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_accepted, peer) = listener.accept().unwrap();
        let metadata = Metadata::from_headers(&HeaderMap::new(), Some(peer));
        assert_eq!(metadata.stamp.pid, Some(std::process::id() as u64));
        assert_eq!(metadata.attribution.process, Source::Inferred);
        drop(socket);
    }

    #[test]
    fn linux_socket_tables_match_the_connecting_address_and_port() {
        let table = "header\n0: 0100007F:C350 0100007F:2116 01 0:0 0:0 0 1000 0 456\n1: 0100007F:C351 0100007F:2116 01 0:0 0:0 0 1000 0 789\n";
        assert_eq!(
            socket_inode(table, "127.0.0.1:50000".parse().unwrap()).as_deref(),
            Some("456")
        );
        assert!(socket_inode(table, "127.0.0.2:50000".parse().unwrap()).is_none());
        assert!(socket_inode(table, "127.0.0.1:50002".parse().unwrap()).is_none());
    }

    #[test]
    fn large_metadata_pages_fit_the_receivers_response_budget() {
        let (_dir, log) = log();
        let text = "\u{0800}".repeat(256);
        for _ in 0..700 {
            let metadata = Metadata {
                stamp: Stamp {
                    session_id: Some(text.clone()),
                    session_title: Some(text.clone()),
                    origin_label: Some(text.clone()),
                    host: Some(text.clone()),
                    summary: Some("Caller description".into()),
                    ..Stamp::default()
                },
                attribution: Attribution::default(),
            };
            log.begin_with(
                Kind::Install,
                Some(&text),
                Some(&text),
                "install",
                Context {
                    metadata,
                    ..Context::default()
                },
            )
            .unwrap()
            .detach();
        }
        let page = log.page(0).unwrap();
        assert!(page.more);
        assert!(!page.events.is_empty() && page.events.len() < 700);
        assert!(serde_json::to_vec(&page).unwrap().len() < 4 * 1024 * 1024);
        assert!(contract_page(&serde_json::to_value(page).unwrap()));
    }

    #[test]
    fn progress_and_provider_text_never_enter_the_stored_event_bytes() {
        let (_dir, log) = log();
        let mut job = begin(&log, Kind::LlmRequest);
        job.running().unwrap();
        log.progress(&job.local_id, "transient-progress-marker");
        assert_eq!(
            log.get(&job.local_id).unwrap().activity_line.as_deref(),
            Some("transient-progress-marker")
        );
        let payload = br#"{"prompt":"private-prompt-marker","choices":[{"message":{"content":"private-answer-marker"}}],"usage":{"prompt_tokens":12,"completion_tokens":3,"cost_usd":0.01,"unknown":"private-extra-marker"}}"#;
        let mut reader = UsageReader::default();
        reader.push(payload, &log, &job.local_id);
        reader.finish(&log, &job.local_id);
        job.finish(State::Done, "completed").unwrap();
        let bytes = std::fs::read(&log.path).unwrap();
        for forbidden in [
            "private-prompt-marker",
            "private-answer-marker",
            "private-extra-marker",
            "transient-progress-marker",
            "\"prompt\"",
            "\"choices\"",
            "\"activityLine\"",
        ] {
            assert!(
                !String::from_utf8_lossy(&bytes).contains(forbidden),
                "{forbidden}"
            );
        }
        assert_eq!(
            log.get(&job.local_id).unwrap().usage.unwrap().input_tokens,
            12
        );
        assert!(log.get(&job.local_id).unwrap().activity_line.is_none());
    }

    #[test]
    fn streaming_usage_survives_event_separators_and_split_network_chunks() {
        let (_dir, log) = log();
        let job = begin(&log, Kind::LlmRequest);
        let mut reader = UsageReader::default();
        let body = b": keepalive\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"private-stream-answer\"}}]}\n\nevent: message\ndata: {\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":7}}\n\ndata: [DONE]\n\n";
        for bytes in body.chunks(7) {
            reader.push(bytes, &log, &job.local_id);
        }
        reader.finish(&log, &job.local_id);
        assert_eq!(
            log.get(&job.local_id).unwrap().usage.unwrap().output_tokens,
            7
        );
        assert!(
            !String::from_utf8_lossy(&std::fs::read(&log.path).unwrap())
                .contains("private-stream-answer")
        );
    }

    #[test]
    fn resumed_work_clears_the_previous_waiting_line() {
        let (_dir, log) = log();
        let job = begin(&log, Kind::MediaJob);
        log.transition(&job.local_id, State::Stalled, None).unwrap();
        log.progress(&job.local_id, "The job is waiting for memory.");
        assert!(log.get(&job.local_id).unwrap().activity_line.is_some());
        job.running().unwrap();
        assert!(log.get(&job.local_id).unwrap().activity_line.is_none());
    }

    #[test]
    fn embedding_usage_uses_reported_totals_without_inventing_token_counts() {
        let (_dir, log) = log();
        let job = log
            .begin(
                Kind::LlmRequest,
                Some("/v1/embeddings"),
                Some("embed"),
                "embedding",
            )
            .unwrap();
        let mut reader = UsageReader::default();
        reader.push(
            br#"{"usage":{"prompt_tokens":23,"total_tokens":23}}"#,
            &log,
            &job.local_id,
        );
        reader.finish(&log, &job.local_id);
        let usage = log.get(&job.local_id).unwrap().usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (23, 0));
        assert_eq!(usage.source, "reported");
    }

    #[tokio::test]
    async fn summary_timeout_returns_and_drops_the_future_without_a_patch() {
        let (_dir, log) = log();
        let job = begin(&log, Kind::MediaJob);
        let start = std::time::Instant::now();
        fill_summary(&log, &job.local_id, std::future::pending()).await;
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(log.get(&job.local_id).unwrap().summary_source, "none");
    }

    #[tokio::test]
    async fn summaries_patch_later_and_never_overwrite_a_caller_or_compacted_record() {
        let (_dir, log) = log();
        let job = begin(&log, Kind::MediaJob);
        let before = log.page(0).unwrap().next;
        fill_summary(&log, &job.local_id, async {
            Ok(Some("  Describe\na picture  ".into()))
        })
        .await;
        assert_eq!(
            log.get(&job.local_id).unwrap().summary,
            "Describe a picture"
        );
        assert_eq!(
            log.get(&job.local_id).unwrap().summary_source,
            "local-model"
        );
        assert!(cursor(&log.page(0).unwrap().next) > cursor(&before));
        log.patch(&job.local_id, |j| {
            j.summary = "Caller title".into();
            j.summary_source = "caller".into();
        })
        .unwrap();
        fill_summary(&log, &job.local_id, async { Ok(Some("Late reply".into())) }).await;
        assert_eq!(log.get(&job.local_id).unwrap().summary, "Caller title");
        let compacted = begin(&log, Kind::MediaJob);
        log.patch(&compacted.local_id, |j| j.compacted = true)
            .unwrap();
        fill_summary(&log, &compacted.local_id, async {
            Ok(Some("Late reply".into()))
        })
        .await;
        assert_eq!(log.get(&compacted.local_id).unwrap().summary_source, "none");
    }

    #[tokio::test]
    async fn fixed_summary_and_internal_context_prevent_recursive_summary_work() {
        let (_dir, log) = log();
        let mut metadata = Metadata::service();
        metadata.stamp.summary = Some("The node is summarizing job metadata.".into());
        let job = log
            .begin_with(
                Kind::LlmRequest,
                None,
                Some("summarize"),
                "summarize",
                Context {
                    metadata,
                    parent_id: None,
                    suppress_summary: true,
                },
            )
            .unwrap();
        let context = CONTEXT
            .scope(
                Context {
                    suppress_summary: true,
                    ..Context::default()
                },
                async { job.context() },
            )
            .await;
        assert!(context.suppress_summary);
        assert_eq!(log.get(&job.local_id).unwrap().summary_source, "caller");
        assert_eq!(log.page(0).unwrap().events.len(), 1);
    }

    #[test]
    fn produced_pages_meet_the_augur_version_one_validator_checks() {
        let (_dir, log) = log();
        let mut job = begin(&log, Kind::LlmRequest);
        job.running().unwrap();
        job.finish(State::Done, "completed").unwrap();
        let page = serde_json::to_value(log.page(0).unwrap()).unwrap();
        assert!(contract_page(&page));
        let mut invalid = page.clone();
        invalid["events"][1]["seq"] = json!("4");
        assert!(!contract_page(&invalid));
        let mut invalid = page.clone();
        invalid["events"][0]["job"]["prompt"] = json!("forbidden");
        assert!(!contract_page(&invalid));
        let mut invalid = page;
        invalid["events"][0]["job"]["state"] = json!("node-lost");
        assert!(!contract_page(&invalid));
    }

    // These checks use the wire JSON independently of the emitter's Rust types.
    fn contract_page(page: &Value) -> bool {
        fn keys(v: &Value, allowed: &[&str]) -> bool {
            v.as_object()
                .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str())))
        }
        fn number(v: &Value) -> bool {
            v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
        }
        fn text(v: &Value, max: usize) -> bool {
            v.as_str().is_some_and(|s| line(s, max))
        }
        if !keys(page, &["version", "node", "events", "next", "more"])
            || page["version"] != 1
            || !page["node"].as_str().is_some_and(valid_id)
            || !page["next"].as_str().is_some_and(|s| cursor(s).is_some())
            || !page["more"].is_boolean()
        {
            return false;
        }
        let Some(events) = page["events"]
            .as_array()
            .filter(|events| events.len() <= 1000)
        else {
            return false;
        };
        let mut previous = 0;
        for event in events {
            let Some(seq) = event["seq"].as_str().and_then(cursor) else {
                return false;
            };
            let j = &event["job"];
            if !keys(event, &["seq", "at", "job"])
                || seq <= previous
                || previous != 0 && seq != previous + 1
                || !number(&event["at"])
                || !keys(
                    j,
                    &[
                        "id",
                        "node",
                        "localId",
                        "kind",
                        "state",
                        "stamp",
                        "attribution",
                        "summary",
                        "summarySource",
                        "route",
                        "model",
                        "activity",
                        "createdAt",
                        "startedAt",
                        "endedAt",
                        "durationMs",
                        "updatedAt",
                        "lastActivityAt",
                        "activityLine",
                        "parentId",
                        "retryOf",
                        "retriedAs",
                        "usage",
                        "exitReason",
                        "compacted",
                    ],
                )
            {
                return false;
            }
            previous = seq;
            if j["node"] != page["node"]
                || !j["localId"].as_str().is_some_and(valid_id)
                || j["id"]
                    != format!(
                        "{}:{}",
                        j["node"].as_str().unwrap(),
                        j["localId"].as_str().unwrap()
                    )
                || ![
                    "media-job",
                    "llm-request",
                    "model-load",
                    "model-evict",
                    "install",
                    "download",
                ]
                .contains(&j["kind"].as_str().unwrap_or(""))
                || !["queued", "running", "stalled", "done", "failed", "canceled"]
                    .contains(&j["state"].as_str().unwrap_or(""))
            {
                return false;
            }
            let stamp = &j["stamp"];
            if !keys(
                stamp,
                &[
                    "sessionId",
                    "sessionTitle",
                    "origin",
                    "originLabel",
                    "pid",
                    "parentPid",
                    "host",
                    "summary",
                ],
            ) {
                return false;
            }
            for (key, value) in stamp.as_object().unwrap() {
                let valid = match key.as_str() {
                    "pid" | "parentPid" => {
                        value.as_u64().is_some_and(|n| n > 0 && n <= SAFE_INTEGER)
                    }
                    "origin" => value.as_str().is_some_and(origin),
                    "summary" => value.as_str().is_some_and(|s| s == summary_line(s)),
                    _ => text(value, 256),
                };
                if !valid {
                    return false;
                }
            }
            if !keys(&j["attribution"], &["session", "origin", "process", "host"])
                || !["session", "origin", "process", "host"].iter().all(|key| {
                    ["stamped", "inferred", "unknown"]
                        .contains(&j["attribution"][key].as_str().unwrap_or(""))
                })
                || !j["summary"].as_str().is_some_and(|s| s == summary_line(s))
                || !["caller", "local-model", "none"]
                    .contains(&j["summarySource"].as_str().unwrap_or(""))
                || (j["summarySource"] == "none") != (j["summary"] == "")
            {
                return false;
            }
            if !["route", "model", "exitReason"]
                .iter()
                .all(|key| j[key].is_null() || text(&j[key], 256))
                || !text(&j["activity"], 120)
                || !["createdAt", "updatedAt"].iter().all(|key| number(&j[key]))
                || !["startedAt", "endedAt", "durationMs", "lastActivityAt"]
                    .iter()
                    .all(|key| j[key].is_null() || number(&j[key]))
            {
                return false;
            }
            let start = j["startedAt"]
                .as_u64()
                .unwrap_or(j["createdAt"].as_u64().unwrap());
            let end = j["endedAt"].as_u64();
            if start < j["createdAt"].as_u64().unwrap()
                || end.is_some_and(|end| end < start)
                || ["done", "failed", "canceled"].contains(&j["state"].as_str().unwrap())
                    != end.is_some()
                || j["durationMs"] != end.map_or(Value::Null, |end| json!(end - start))
                || !j["compacted"].is_boolean()
            {
                return false;
            }
            for key in ["parentId", "retryOf", "retriedAs"] {
                if !j[key].is_null()
                    && !j[key].as_str().is_some_and(|id| {
                        j["id"] != id
                            && id
                                .split_once(':')
                                .is_some_and(|(n, l)| valid_id(n) && valid_id(l))
                    })
                {
                    return false;
                }
            }
            if let Some(value) = j.get("activityLine")
                && !value.as_str().is_some_and(|s| s == summary_line(s))
            {
                return false;
            }
            let usage = &j["usage"];
            if !usage.is_null() {
                if !keys(
                    usage,
                    &[
                        "inputTokens",
                        "outputTokens",
                        "cachedReadTokens",
                        "cachedWriteTokens",
                        "reasoningTokens",
                        "reasoningInOutput",
                        "costUsd",
                        "currency",
                        "source",
                    ],
                ) || usage["source"] != "reported"
                    || !number(&usage["inputTokens"])
                    || !number(&usage["outputTokens"])
                {
                    return false;
                }
                for (key, value) in usage.as_object().unwrap() {
                    if match key.as_str() {
                        "source" => false,
                        "currency" => !text(value, 8),
                        "reasoningInOutput" => !value.is_boolean(),
                        _ => !number(value),
                    } {
                        return false;
                    }
                }
            }
        }
        if events.is_empty() {
            page["more"] == false
        } else {
            page["next"].as_str().and_then(cursor) == Some(previous)
        }
    }
}
