//! Install requests: an agent may ask for a catalog model, and the owner approves or denies it.
//! A download is a trust decision, so nothing is fetched until a key with manage scope approves.

use crate::installer::{self, InstallError};
use cogitator_core::catalog::Catalog;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Waiting for the owner.
    Pending,
    /// Approved and downloading.
    Approved,
    Done,
    Failed,
    Denied,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallRequest {
    pub id: String,
    #[serde(default)]
    pub ledger_id: Option<String>,
    pub catalog_id: String,
    pub title: String,
    pub kind: String,
    pub source: String,
    pub provenance: String,
    pub size_mb: u64,
    pub requested_by: String,
    pub status: Status,
    #[serde(default)]
    pub error: Option<String>,
    /// The model id clients can use once the install is done, when Cogitator could register it as an engine.
    #[serde(default)]
    pub served_as: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("no model named {0} in the catalog")]
    UnknownModel(String),
    #[error("{0} is already installed")]
    AlreadyInstalled(String),
    #[error("{title} needs about {need_mb} MB of memory to load and this machine's budget is {budget_mb} MB, so it could never run here; nothing was requested")]
    DoesNotFit { title: String, need_mb: u64, budget_mb: u64 },
    #[error("no install request {0}")]
    NotFound(String),
    #[error("request {0} is not waiting for a decision")]
    NotPending(String),
    #[error("{0}")]
    Io(String),
}

#[derive(Clone)]
pub struct InstallQueue {
    inner: Arc<Inner>,
}

struct Inner {
    data_dir: PathBuf,
    endpoint: String,
    client: reqwest::Client,
    requests: Mutex<Vec<InstallRequest>>,
    registrar: Option<Registrar>,
    budget: Option<Budget>,
    job_log: Option<Arc<crate::jobs::JobLog>>,
}

/// Called after a download finishes; returns the engine ids it registered.
pub type Registrar = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Returns the memory budget in MB the machine can load a model into.
pub type Budget = Arc<dyn Fn() -> u64 + Send + Sync>;

impl InstallQueue {
    pub fn open(data_dir: PathBuf, endpoint: String) -> Self {
        let requests = std::fs::read(data_dir.join("installs.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<InstallRequest>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            // A download that was running when the host stopped did not finish.
            .map(|mut r| {
                if r.status == Status::Approved {
                    r.status = Status::Failed;
                    r.error = Some("the host stopped before the download finished; request it again".into());
                }
                r
            })
            .collect();
        let client = reqwest::Client::builder().no_proxy().build().expect("http client");
        let job_log = crate::jobs::JobLog::open(&data_dir).ok();
        Self { inner: Arc::new(Inner { data_dir, endpoint, client, requests: Mutex::new(requests), registrar: None, budget: None, job_log }) }
    }

    /// Runs `registrar` after each finished download so the new model can be served without a restart.
    pub fn with_registrar(self, registrar: Registrar) -> Self {
        let i = &self.inner;
        let inner = Inner {
            data_dir: i.data_dir.clone(),
            endpoint: i.endpoint.clone(),
            client: i.client.clone(),
            requests: Mutex::new(i.requests.lock().unwrap().clone()),
            registrar: Some(registrar),
            budget: i.budget.clone(),
            job_log: i.job_log.clone(),
        };
        Self { inner: Arc::new(inner) }
    }

    /// Refuses a request for a model that is larger than `budget` before anything is downloaded.
    pub fn with_budget(self, budget: Budget) -> Self {
        let i = &self.inner;
        let inner = Inner {
            data_dir: i.data_dir.clone(),
            endpoint: i.endpoint.clone(),
            client: i.client.clone(),
            requests: Mutex::new(i.requests.lock().unwrap().clone()),
            registrar: i.registrar.clone(),
            budget: Some(budget),
            job_log: i.job_log.clone(),
        };
        Self { inner: Arc::new(inner) }
    }

    pub fn list(&self) -> Vec<InstallRequest> {
        self.inner.requests.lock().unwrap().clone()
    }

    pub fn request(&self, catalog_id: &str, requested_by: &str) -> Result<InstallRequest, RequestError> {
        let catalog = Catalog::for_data(&self.inner.data_dir);
        let entry = catalog.get(catalog_id).map_err(|_| RequestError::UnknownModel(catalog_id.to_string()))?;
        let lock = installer::ModelLock::load(&self.inner.data_dir).map_err(|e| RequestError::Io(e.to_string()))?;
        if lock.models.iter().any(|m| m.catalog.as_deref() == Some(catalog_id)) {
            return Err(RequestError::AlreadyInstalled(catalog_id.to_string()));
        }
        if let Some(budget) = &self.inner.budget {
            let (need_mb, budget_mb) = (entry.memory_mb, budget());
            if need_mb > budget_mb {
                return Err(RequestError::DoesNotFit { title: entry.title.clone(), need_mb, budget_mb });
            }
        }
        let mut reqs = self.inner.requests.lock().unwrap();
        if let Some(open) = reqs.iter().find(|r| r.catalog_id == catalog_id && matches!(r.status, Status::Pending | Status::Approved)) {
            return Ok(open.clone());
        }
        let mut raw = [0u8; 6];
        getrandom::fill(&mut raw).map_err(|e| RequestError::Io(e.to_string()))?;
        let req = InstallRequest {
            id: hex::encode(raw),
            ledger_id: Some(self.inner.job_log.as_ref().ok_or_else(|| RequestError::Io("The job log is unavailable.".into()))?.begin(crate::jobs::Kind::Install, Some("/v1/cogitator/installs"), Some(catalog_id), "install model").map_err(|_| RequestError::Io("The job log is unavailable.".into()))?.detach()),
            catalog_id: catalog_id.to_string(),
            title: entry.title.clone(),
            kind: entry.kind.clone(),
            source: entry.source.clone(),
            provenance: entry.provenance.clone(),
            size_mb: entry.files.iter().map(|f| f.size).sum::<u64>() / 1_000_000,
            requested_by: requested_by.to_string(),
            status: Status::Pending,
            error: None,
            served_as: None,
        };
        reqs.push(req.clone());
        self.save(&reqs);
        Ok(req)
    }

    pub fn deny(&self, id: &str) -> Result<InstallRequest, RequestError> {
        let mut reqs = self.inner.requests.lock().unwrap();
        let r = reqs.iter_mut().find(|r| r.id == id).ok_or_else(|| RequestError::NotFound(id.to_string()))?;
        if r.status != Status::Pending {
            return Err(RequestError::NotPending(id.to_string()));
        }
        if let (Some(log), Some(id)) = (&self.inner.job_log, &r.ledger_id) {
            log.transition(id, crate::jobs::State::Canceled, Some("denied")).map_err(|_| RequestError::Io("The job log is unavailable.".into()))?;
        }
        r.status = Status::Denied;
        let out = r.clone();
        self.save(&reqs);
        Ok(out)
    }

    /// Marks the request approved and starts the download in the background.
    pub fn approve(&self, id: &str) -> Result<InstallRequest, RequestError> {
        let out = {
            let mut reqs = self.inner.requests.lock().unwrap();
            let r = reqs.iter_mut().find(|r| r.id == id).ok_or_else(|| RequestError::NotFound(id.to_string()))?;
            if r.status != Status::Pending {
                return Err(RequestError::NotPending(id.to_string()));
            }
            if let (Some(log), Some(id)) = (&self.inner.job_log, &r.ledger_id) {
                log.transition(id, crate::jobs::State::Running, None).map_err(|_| RequestError::Io("The job log is unavailable.".into()))?;
            }
            r.status = Status::Approved;
            let out = r.clone();
            self.save(&reqs);
            out
        };
        let queue = self.clone();
        let (id, catalog_id) = (out.id.clone(), out.catalog_id.clone());
        let context = out.ledger_id.as_ref().and_then(|id| self.inner.job_log.as_ref()?.context(id)).unwrap_or_default();
        tokio::spawn(crate::jobs::CONTEXT.scope(context, async move {
            let result = queue.pull(&catalog_id).await;
            queue.finish(&id, result);
        }));
        Ok(out)
    }

    async fn pull(&self, catalog_id: &str) -> Result<(), InstallError> {
        let catalog = Catalog::for_data(&self.inner.data_dir);
        let entry = catalog.get(catalog_id).map_err(|e| InstallError::Other(e.to_string()))?;
        installer::pull_catalog(&self.inner.client, &self.inner.data_dir, &self.inner.endpoint, entry, &|_, _, _| {}).await?;
        Ok(())
    }

    fn finish(&self, id: &str, result: Result<(), InstallError>) {
        let registered = match (&result, &self.inner.registrar) {
            (Ok(()), Some(register)) => register(),
            _ => Vec::new(),
        };
        let mut reqs = self.inner.requests.lock().unwrap();
        if let Some(r) = reqs.iter_mut().find(|r| r.id == id) {
            if let (Some(log), Some(id)) = (&self.inner.job_log, &r.ledger_id)
                && log.transition(id, if result.is_ok() { crate::jobs::State::Done } else { crate::jobs::State::Failed }, Some(if result.is_ok() { "installed" } else { "install_failed" })).is_err()
            {
                tracing::error!("The job log could not record a finished install.");
            }
            match result {
                Ok(()) => {
                    r.status = Status::Done;
                    r.served_as = registered.into_iter().find(|m| *m == r.catalog_id);
                }
                Err(e) => {
                    r.status = Status::Failed;
                    r.error = Some(e.to_string());
                }
            }
        }
        self.save(&reqs);
    }

    fn save(&self, reqs: &[InstallRequest]) {
        let path = self.inner.data_dir.join("installs.json");
        let tmp = path.with_extension("json.tmp");
        if std::fs::create_dir_all(&self.inner.data_dir).is_ok()
            && let Ok(bytes) = serde_json::to_vec_pretty(reqs)
            && std::fs::write(&tmp, bytes).is_ok()
        {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}
