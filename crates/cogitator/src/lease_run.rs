//! The `cogitator lease` command: runs a program inside a memory lease and releases the lease when the program exits.

use crate::client::{Gateway, Refusal};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// The memory to borrow and the program to run with it.
#[derive(Debug, Default)]
pub struct Plan {
    pub holder: Option<String>,
    pub reason: String,
    pub vram_mb: u64,
    pub ram_mb: u64,
    pub ttl_secs: Option<u64>,
    pub wait_secs: u64,
    pub command: Vec<String>,
}

/// Interval between reads of the lease while the program runs, to find out whether the owner wants the memory back.
const CHECK_EVERY: Duration = Duration::from_secs(10);
/// Longer than any host's own limit, so the host's maximum decides how long the lease lasts.
const LONGEST: u64 = u32::MAX as u64;
/// Time limit for a lease with no process id tying it to this command. It is renewed while the program runs, so if
/// the command is killed, the memory stays held for at most this long.
const HEARTBEAT_SECS: u64 = 120;
const HOLDER_MAX: usize = 80;

/// Borrows the memory, runs the program, releases the memory, and returns the program's exit code.
pub async fn run(gw: &Gateway, plan: Plan) -> Result<i32> {
    let (program, args) = plan.command.split_first().context("name a program to run after --")?;
    let holder = plan.holder.clone().unwrap_or_else(|| {
        Path::new(program).file_stem().map_or_else(|| program.clone(), |name| name.to_string_lossy().into_owned()).chars().take(HOLDER_MAX).collect()
    });
    let mut body = json!({"holder": holder, "vram_mb": plan.vram_mb, "ram_mb": plan.ram_mb, "wait_secs": plan.wait_secs, "ttl_secs": plan.ttl_secs.unwrap_or(LONGEST)});
    if !plan.reason.is_empty() {
        body["reason"] = json!(plan.reason);
    }
    let (lease, tied) = borrow(gw, body.clone()).await?;
    let id = lease["id"].as_str().context("the gateway returned no lease id")?.to_string();
    // With no process to watch, the gateway finds out that this command died only when the time limit passes.
    let heartbeat = !tied && plan.ttl_secs.is_none();
    if heartbeat {
        renew(gw, &id).await?;
    }

    let ran = match tokio::process::Command::new(program).args(args).spawn() {
        Ok(mut child) => wait_for(gw, &id, heartbeat, &mut child).await,
        Err(e) => Err(anyhow::Error::new(e).context(format!("starting {program}"))),
    };
    if let Err(e) = gw.post(&format!("/api/v1/lease/{id}/release"), &json!({})).await {
        eprintln!("The lease stays in place until its time limit because it could not be released: {e}");
    }
    ran
}

/// Requests the lease and ties it to this process when the gateway can see it. Memory used by this process's children
/// then counts as its own, and the lease ends with the process even if it is killed. A gateway behind a tunnel or in
/// a container cannot see this process.
async fn borrow(gw: &Gateway, mut body: Value) -> Result<(Value, bool)> {
    if gw.is_local() {
        body["pid"] = json!(std::process::id());
        match gw.post("/api/v1/lease", &body).await {
            Ok(lease) => return Ok((lease, true)),
            Err(e) if e.downcast_ref::<Refusal>().is_some_and(|r| r.status == reqwest::StatusCode::BAD_REQUEST) => {
                body.as_object_mut().map(|fields| fields.remove("pid"));
            }
            Err(e) => return Err(e),
        }
    }
    Ok((gw.post("/api/v1/lease", &body).await?, false))
}

async fn renew(gw: &Gateway, id: &str) -> Result<()> {
    gw.post(&format!("/api/v1/lease/{id}/renew"), &json!({"ttl_secs": HEARTBEAT_SECS})).await.map(drop)
}

async fn wait_for(gw: &Gateway, id: &str, mut heartbeat: bool, child: &mut tokio::process::Child) -> Result<i32> {
    let mut check = tokio::time::interval(CHECK_EVERY);
    let mut warned = false;
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        #[cfg(unix)]
        let stop = term.recv();
        #[cfg(not(unix))]
        let stop = std::future::pending::<Option<()>>();
        tokio::select! {
            status = child.wait() => return Ok(code_of(status?)),
            // Ctrl-C in the terminal reaches the program too, so wait for the program to finish before releasing the
            // lease.
            _ = tokio::signal::ctrl_c() => {}
            _ = stop => forward_term(child.id()),
            _ = check.tick() => {
                if heartbeat && let Err(e) = renew(gw, id).await {
                    // Retry only when the gateway did not answer. A refusal is final.
                    if e.downcast_ref::<Refusal>().is_some() {
                        heartbeat = false;
                        eprintln!("The gateway refused to renew the lease: {e}");
                    }
                }
                if !warned && let Some(notice) = notice(gw, id).await {
                    warned = true;
                    eprintln!("{notice}");
                }
            }
        }
    }
}

/// The message about the lease to show the person running the command, if there is one.
async fn notice(gw: &Gateway, id: &str) -> Option<String> {
    let status = gw.get("/api/v1/lease").await.ok()?;
    let Some(lease) = status["leases"].as_array()?.iter().find(|l| l["id"] == id) else {
        return Some("The lease ended while the program is still running, because it reached its time limit or the owner ended it. Local models may now load into the same memory.".to_string());
    };
    lease["wanted_back"].as_str().map(|why| format!("Stop the program when convenient, because the owner wants the memory back: {why}"))
}

#[cfg(unix)]
fn forward_term(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
    }
}

#[cfg(not(unix))]
fn forward_term(_pid: Option<u32>) {}

fn code_of(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}
