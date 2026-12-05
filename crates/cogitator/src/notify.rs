//! A desktop notice for the person at the machine. Only Windows shows one; elsewhere it is a log line.

const CRESSET_BRIDGE: &str = r#"
import { Worker } from "node:worker_threads";
// The kit can block on disk or a credential command, so the bridge keeps its deadline in the parent thread.
const worker = new Worker(`
  const { workerData: { client, event, directOk } } = require("node:worker_threads");
  const { pathToFileURL } = require("node:url");
  async function copy() {
    const { loadConfig, senderConfig, getToken, sendEvent } = await import(pathToFileURL(client).href);
    const sender = "cogitator-toasts";
    const cfg = loadConfig();
    const entry = cfg.senders?.[sender];
    if (entry?.mode !== "both" && entry?.mode !== "cresset") return;
    const settings = senderConfig(cfg, sender);
    if (!settings.url?.trim()) return;
    let token;
    try {
      token = getToken({ ...settings, secret_timeout_seconds: 2 });
    } catch {
      return;
    }
    cfg.senders = { ...cfg.senders, [sender]: { ...entry, mode: "both", remote_config: false, timeout_seconds: 4, defaults: {} } };
    await sendEvent(event, sender, { cfg, token, fallback: () => directOk });
  }
  copy().catch(() => { process.exitCode = 1; });
`, {
  eval: true,
  execArgv: [],
  workerData: { client: process.argv[1], event: JSON.parse(process.argv[2]), directOk: process.argv[3] === "true" },
});
const deadline = setTimeout(() => process.exit(1), Number(process.argv[4]));
worker.on("error", () => { process.exitCode = 1; });
worker.on("exit", (code) => {
  clearTimeout(deadline);
  process.exitCode = code || process.exitCode;
});
"#;

fn cresset_delivery(client: &std::ffi::OsStr, event: &serde_json::Value, direct_ok: bool, timeout_ms: u32) -> bool {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut command = Command::new("node");
    command.args(["--input-type=module", "-e", CRESSET_BRIDGE, "--"])
        .arg(client).arg(event.to_string()).arg(direct_ok.to_string()).arg(timeout_ms.to_string())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.status().is_ok_and(|status| status.success())
}

fn cresset_event(title: &str) -> serde_json::Value {
    let (title, class, severity) = match title {
        "Cogitator is freeing video memory" => (title, "memory-pressure", 3),
        "Cogitator is still using the GPU" => (title, "gpu-held", 4),
        _ => ("Cogitator load gate notice", "gate-status", 4),
    };
    serde_json::json!({
        "title": title, "class": class, "severity": severity, "category": "local", "scope": "owner"
    })
}

#[cfg(windows)]
fn local_toast(title: &str, body: &str) -> bool {
    use tauri_winrt_notification::Toast;
    if let Err(e) = Toast::new(Toast::POWERSHELL_APP_ID).title(title).text1(body).show() {
        tracing::warn!(error = %e, "could not show the notice");
        return false;
    }
    true
}

#[cfg(not(windows))]
fn local_toast(title: &str, body: &str) -> bool {
    tracing::info!(%title, %body, "notice");
    true
}

fn toast_then_copy(title: &str, body: &str, show: impl FnOnce(&str, &str) -> bool, copy: impl FnOnce(&str, bool)) {
    let direct_ok = show(title, body);
    copy(title, direct_ok);
}

fn queue_copy(title: &str, direct_ok: bool) {
    if let Some(client) = std::env::var_os("CRESSET_CLIENT_PATH").filter(|path| !path.is_empty()) {
        let event = cresset_event(title);
        let _ = std::thread::Builder::new().spawn(move || cresset_delivery(&client, &event, direct_ok, 10_000));
    }
}

#[cfg(windows)]
pub fn toast(title: &str, body: &str) {
    let (title, body) = (title.to_owned(), body.to_owned());
    // The desktop shell can block the async worker.
    std::thread::spawn(move || toast_then_copy(&title, &body, local_toast, queue_copy));
}

#[cfg(not(windows))]
pub fn toast(title: &str, body: &str) {
    toast_then_copy(title, body, local_toast, queue_copy);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cresset_bridge_checks_opt_in_and_credentials_and_bounds_the_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let client = tmp.path().join("stub.mjs");
        let receipt = tmp.path().join("copied");
        let stub = r#"
import { writeFileSync } from "node:fs";
const name = "cogitator-toasts";
export const loadConfig = () => ({
  default_mode: "both",
  senders: { [name]: { mode: "MODE", defaults: { body: "private default" } } },
});
export const senderConfig = () => ({ url: "ENDPOINT" });
export const getToken = () => {
  if ("CREDENTIAL" === "missing") throw new Error("missing credential");
  return "stub";
};
export async function sendEvent(event, sender, { cfg, token, fallback }) {
  const entry = cfg.senders[sender];
  if (event.title === "No copy" || sender !== name || entry.mode !== "both" ||
      entry.remote_config !== false || Object.keys(entry.defaults).length !== 0 ||
      entry.timeout_seconds !== 4 || token !== "stub" || fallback() !== event.directOk) {
    throw new Error("copy mismatch");
  }
  writeFileSync(new URL("copied", import.meta.url), "");
  if (event.title === "Slow copy") await new Promise(resolve => setTimeout(resolve, 5000));
}
"#;
        for (mode, endpoint, credential, title, direct_ok) in [
            ("cresset", "https://cresset.example.test", "present", "Copy", true),
            ("both", "https://cresset.example.test", "present", "Copy", false),
            ("direct", "https://cresset.example.test", "present", "No copy", true),
            ("", "https://cresset.example.test", "present", "No copy", true),
            ("both", "", "present", "No copy", true),
            ("both", "https://cresset.example.test", "missing", "No copy", true),
        ] {
            std::fs::write(&client, stub.replace("MODE", mode).replace("ENDPOINT", endpoint).replace("CREDENTIAL", credential)).unwrap();
            let event = serde_json::json!({ "title": title, "directOk": direct_ok });
            assert!(cresset_delivery(client.as_os_str(), &event, direct_ok, 10_000), "{mode}, {endpoint}, {credential}");
            assert_eq!(receipt.exists(), title == "Copy", "{mode}, {endpoint}, {credential}");
            if receipt.exists() { std::fs::remove_file(&receipt).unwrap(); }
        }
        std::fs::write(&client, stub.replace("MODE", "both").replace("ENDPOINT", "https://cresset.example.test")).unwrap();
        let event = serde_json::json!({ "title": "Slow copy", "directOk": true });
        assert!(!cresset_delivery(client.as_os_str(), &event, true, 2_000));
        assert!(receipt.exists());
    }

    #[test]
    fn the_desktop_notice_gets_its_body_before_cresset_receives_a_receipt() {
        let shown = std::cell::Cell::new(false);
        let title = "Cogitator is freeing video memory";
        let body = "A private model path";
        toast_then_copy(title, body, |sent_title, sent_body| {
            assert_eq!((sent_title, sent_body), (title, body));
            shown.set(true);
            false
        }, |copy_title, direct_ok| {
            assert!(shown.get());
            assert!(!direct_ok);
            let warn = cresset_event(copy_title);
            assert_eq!(warn["severity"], 3);
            assert_eq!(warn["class"], "memory-pressure");
            assert!(!warn.to_string().contains(body));
            assert!(warn.get("description").is_none());
        });
        let info = cresset_event("Cogitator is still using the GPU");
        assert_eq!(info["severity"], 4);
        assert_eq!(info["scope"], "owner");
        assert_eq!(cresset_event("private title")["title"], "Cogitator load gate notice");
    }

    /// Shows a real notice; run by hand with `cargo test shows_a_notice -- --ignored` to see the desktop toast.
    #[test]
    #[ignore = "shows a desktop notice"]
    fn shows_a_notice() {
        super::toast("Cogitator is still using the GPU", "gemma-4-12b (6.8 GB) is idle and releases in about 1 min 40 s. Nothing new loads until the machine has been quiet for 5 min.");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}
