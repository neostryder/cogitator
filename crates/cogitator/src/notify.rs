//! Notification delivery falls back to the desktop on Windows and the local log elsewhere.

const CRESSET_BRIDGE: &str = r#"
import { Worker } from "node:worker_threads";
// The kit can block on disk or a credential command, so the bridge keeps its deadline in the parent thread.
const worker = new Worker(`
  const { parentPort, workerData: { client, event } } = require("node:worker_threads");
  const { pathToFileURL } = require("node:url");
  async function send() {
    const { loadConfig, senderConfig, getToken, buildEvent, httpPost } = await import(pathToFileURL(client).href);
    const sender = "cogitator-toasts";
    const cfg = loadConfig();
    const entry = cfg.senders?.[sender];
    // Legacy "both" uses the same Cresset-first path as "cresset".
    if (entry?.mode !== "both" && entry?.mode !== "cresset") return false;
    const settings = senderConfig(cfg, sender);
    if (!settings.url?.trim()) return false;
    const token = getToken({ ...settings, secret_timeout_seconds: 2 });
    if (!token) return false;
    // A one-shot post keeps failed alerts out of the kit's retry spool.
    const payload = buildEvent(event, { ...settings, defaults: {} });
    const { status } = await httpPost(settings.url, "/v1/events", token, payload, 4);
    return status >= 200 && status < 300;
  }
  send().then(accepted => parentPort.postMessage(accepted), () => parentPort.postMessage(false));
`, {
  eval: true,
  execArgv: [],
  workerData: { client: process.argv[1], event: JSON.parse(process.argv[2]) },
});
setTimeout(() => process.exit(1), Number(process.argv[3]));
worker.once("message", accepted => process.exit(accepted === true ? 0 : 1));
worker.once("error", () => process.exit(1));
worker.once("exit", () => process.exit(1));
"#;

fn cresset_delivery(client: &std::ffi::OsStr, event: &serde_json::Value, timeout_ms: u32) -> bool {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut command = Command::new("node");
    command.args(["--input-type=module", "-e", CRESSET_BRIDGE, "--"])
        .arg(client).arg(event.to_string()).arg(timeout_ms.to_string())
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
fn local_toast(title: &str, body: &str) {
    use tauri_winrt_notification::Toast;
    if let Err(e) = Toast::new(Toast::POWERSHELL_APP_ID).title(title).text1(body).show() {
        tracing::warn!(%title, error = %e, "could not show the notice");
    }
}

#[cfg(not(windows))]
fn local_toast(title: &str, body: &str) {
    tracing::info!(%title, %body, "notice");
}

fn deliver_toast(title: &str, body: &str, send: impl FnOnce() -> bool, show: impl FnOnce(&str, &str)) {
    if !send() {
        show(title, body);
    }
}

fn notifications_disabled(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

pub fn toast(title: &str, body: &str) {
    if notifications_disabled(std::env::var_os("COGITATOR_NO_NOTIFY")) {
        return;
    }
    let client = std::env::var_os("CRESSET_CLIENT_PATH").filter(|path| !path.is_empty());
    #[cfg(not(windows))]
    if client.is_none() {
        return local_toast(title, body);
    }
    let (title, body) = (title.to_owned(), body.to_owned());
    // The bridge and the desktop shell can block the async worker.
    std::thread::spawn(move || {
        deliver_toast(&title, &body, || {
            client.is_some_and(|client| {
                std::path::Path::new(&client).is_file() && cresset_delivery(&client, &cresset_event(&title), 10_000)
            })
        }, local_toast);
    });
}

pub fn share_request(command: Option<&[String]>, person: &str, want: &str) {
    share_request_with(
        notifications_disabled(std::env::var_os("COGITATOR_NO_NOTIFY")), command, person, want, toast,
        |mut command| {
            std::thread::spawn(move || {
                if !command.status().is_ok_and(|status| status.success()) {
                    tracing::warn!("share request notification failed");
                }
            });
        },
    );
}

fn share_request_with(
    disabled: bool,
    command: Option<&[String]>,
    person: &str,
    want: &str,
    notice: impl FnOnce(&str, &str),
    run: impl FnOnce(std::process::Command),
) {
    if disabled {
        return;
    }
    #[cfg(windows)]
    let body = &format!("{person} requested {want}");
    #[cfg(not(windows))]
    let body = "A guest requested a grant.";
    notice("Cogitator share request", body);
    if let Some((program, args)) = command.and_then(|command| command.split_first()) {
        let mut command = std::process::Command::new(program);
        command.args(args).arg(person).arg(want)
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        run(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_request_runs_the_hook_regardless_of_relay_acknowledgment() {
        let command = ["stub-hook".into(), "fixed-arg".into()];
        for (disabled, acknowledged, hooks, toasts) in [
            (false, true, 1, 0),
            (false, false, 1, 1),
            (true, false, 0, 0),
        ] {
            let (mut sent, mut shown, mut ran) = (0, 0, 0);
            share_request_with(disabled, Some(&command), "Guest", "Chat", |title, body| {
                deliver_toast(title, body, || {
                    sent += 1;
                    acknowledged
                }, |_, _| shown += 1);
            }, |command| {
                assert_eq!(command.get_program(), "stub-hook");
                assert_eq!(command.get_args().collect::<Vec<_>>(), ["fixed-arg", "Guest", "Chat"]);
                ran += 1;
            });
            assert_eq!((sent, shown, ran), (usize::from(!disabled), toasts, hooks));
        }
    }

    #[test]
    fn cresset_acknowledgment_suppresses_the_toast_and_failures_are_never_retried() {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let client = tmp.path().join("stub.mjs");
        let attempts = tmp.path().join("attempts");
        let stub = r#"
import { appendFileSync } from "node:fs";
const name = "cogitator-toasts";
export const loadConfig = () => ({
  default_mode: "both",
  senders: "MODE" ? { [name]: { mode: "MODE" } } : {},
});
export const senderConfig = (_, sender) => ({ name: sender, url: "ENDPOINT", defaults: { body: "private default" } });
export const getToken = ({ secret_timeout_seconds }) => {
  if (secret_timeout_seconds !== 2 || "RESULT" === "missing") throw new Error("missing credential");
  return "stub";
};
export function buildEvent(event, sender) {
  if (sender.name !== name || Object.keys(sender.defaults).length !== 0) throw new Error("unexpected defaults");
  return event;
}
export async function httpPost(url, path, token, event, timeout) {
  if (url !== "https://cresset.example.test" || path !== "/v1/events" || token !== "stub" || timeout !== 4 ||
      event.title !== "Cogitator is freeing video memory" || event.severity !== 3 || "body" in event) {
    throw new Error("receipt mismatch");
  }
  appendFileSync(new URL("attempts", import.meta.url), "post\n");
  if ("RESULT" === "down") throw new Error("unreachable");
  return { status: "RESULT" === "refused" ? 503 : 202 };
}
"#;
        let url = "https://cresset.example.test";
        let title = "Cogitator is freeing video memory";
        let body = "A private model path";
        for (mode, endpoint, result, toasts, posts) in [
            ("cresset", url, "ack", 0, 1),
            ("both", url, "ack", 0, 2),
            ("cresset", url, "down", 1, 3),
            ("both", url, "refused", 1, 4),
            ("direct", url, "ack", 1, 4),
            ("", url, "ack", 1, 4),
            ("both", "", "ack", 1, 4),
            ("both", url, "missing", 1, 4),
            ("cresset", url, "ack", 0, 5),
        ] {
            std::fs::write(&client, stub.replace("MODE", mode).replace("ENDPOINT", endpoint).replace("RESULT", result)).unwrap();
            let mut shown = 0;
            deliver_toast(title, body, || cresset_delivery(client.as_os_str(), &cresset_event(title), 10_000), |sent_title, sent_body| {
                assert_eq!((sent_title, sent_body), (title, body));
                assert_eq!(std::fs::read_to_string(&attempts).unwrap(), "post\n".repeat(posts));
                shown += 1;
            });
            assert_eq!(shown, toasts, "{mode}, {endpoint}, {result}");
            assert_eq!(std::fs::read_to_string(&attempts).unwrap(), "post\n".repeat(posts));
        }
    }

    #[test]
    fn a_hanging_cresset_post_is_bounded_and_falls_back_once() {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let client = tmp.path().join("stub.mjs");
        let attempts = tmp.path().join("attempts");
        std::fs::write(&client, r#"
import { appendFileSync } from "node:fs";
export const loadConfig = () => ({ senders: { "cogitator-toasts": { mode: "cresset" } } });
export const senderConfig = () => ({ url: "https://cresset.example.test" });
export const getToken = () => "stub";
export const buildEvent = event => event;
export function httpPost() {
  appendFileSync(new URL("attempts", import.meta.url), "post\n");
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 30000);
  appendFileSync(new URL("attempts", import.meta.url), "late\n");
  return { status: 202 };
}
"#).unwrap();
        let title = "Cogitator is still using the GPU";
        let start = std::time::Instant::now();
        let mut shown = 0;
        deliver_toast(title, "detail", || cresset_delivery(client.as_os_str(), &cresset_event(title), 2_000), |_, _| shown += 1);
        assert!(start.elapsed() < std::time::Duration::from_secs(8));
        assert_eq!(shown, 1);
        assert_eq!(std::fs::read_to_string(attempts).unwrap(), "post\n");
    }

    #[test]
    fn cresset_receipts_keep_fixed_titles_and_numeric_tiers() {
        let title = "Cogitator is freeing video memory";
        let warn = cresset_event(title);
        assert_eq!(warn["severity"], 3);
        assert_eq!(warn["class"], "memory-pressure");
        assert!(warn.get("description").is_none());
        let info = cresset_event("Cogitator is still using the GPU");
        assert_eq!(info["severity"], 4);
        assert_eq!(info["scope"], "owner");
        assert_eq!(cresset_event("private title")["title"], "Cogitator load gate notice");
    }

    #[test]
    fn any_nonempty_setting_disables_notifications() {
        assert!(!notifications_disabled(None));
        assert!(!notifications_disabled(Some("".into())));
        assert!(notifications_disabled(Some("1".into())));
        assert!(notifications_disabled(Some("0".into())));
    }
}
