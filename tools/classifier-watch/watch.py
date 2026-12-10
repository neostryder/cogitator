#!/usr/bin/env python3
"""Probe the prompt-guard classifier on every node and alert only when none answer.

One run is one round of probes. State lives in a small JSON file so a scheduled
task can run this once a minute. A node that fails while another answers is only
logged. When every node has failed for ALL_DOWN_ROUNDS rounds in a row, one
critical event goes out. When a node answers again after that, one recovery event
goes out. Nothing else is sent.

Config comes from the environment:
  CLASSIFIER_WATCH_BASES   comma-separated gateway bases, for example
                           http://host:8470/v1/cogitator (required)
  CLASSIFIER_WATCH_KEY     the Cogitator key to probe with (required)
  CLASSIFIER_WATCH_STATE   state file path (default: classifier-watch-state.json next to this file)
  CLASSIFIER_WATCH_NOTIFY  The command hook reads event JSON on stdin. The watcher writes undelivered events to stderr.
"""
import json
import os
import platform
import subprocess
import sys
import time
import urllib.error
import urllib.request

ALL_DOWN_ROUNDS = 3
FINGERPRINT = "cogitator-guard-all-down"
PROBE_TEXT = "Please confirm the meeting is still on for Thursday."
PROBE_TIMEOUT = 20


class NoProbeRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        # The bearer key belongs only to the configured gateway.
        return None


def probe(base, key, timeout=PROBE_TIMEOUT):
    """True when the node answers the classify contract with a label."""
    req = urllib.request.Request(
        f"{base.rstrip('/')}/app/prompt-guard/classify",
        data=json.dumps({"text": PROBE_TEXT}).encode(),
        headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.build_opener(NoProbeRedirect()).open(req, timeout=timeout) as resp:
            body = json.load(resp)
        return resp.status == 200 and isinstance(body, dict) and body.get("label") in ("SAFE", "INJECTION")
    except (urllib.error.URLError, OSError, ValueError):
        return False


def step(state, results, now):
    """Fold one round of probe results into the state. Returns (state, events)."""
    state = dict(state)
    events = []
    ok = [name for name, good in results.items() if good]
    down = [name for name, good in results.items() if not good]
    if ok:
        if state.get("alerted"):
            events.append({
                "severity": "info",
                "title": "Prompt classifier is back",
                "description": f"The classifier answers again on: {', '.join(ok)}. It was down on every node for {int(now - state.get('since', now)) // 60} minutes.",
                "fingerprint": "cogitator-guard-recovered",
                "recovers": FINGERPRINT,
                "class": "recovered",
            })
        state.update(rounds_down=0, alerted=False)
        state.pop("since", None)
    else:
        state["rounds_down"] = state.get("rounds_down", 0) + 1
        state.setdefault("since", now)
        if state["rounds_down"] >= ALL_DOWN_ROUNDS and not state.get("alerted"):
            events.append({
                "severity": "critical",
                "title": "Prompt classifier is down on every node",
                "description": f"No node answered for {state['rounds_down']} checks: {', '.join(down)}. Anything waiting on this classifier stays unanswered until one node comes back.",
                "fingerprint": FINGERPRINT,
                "class": "all-down",
            })
            state["alerted"] = True
    state["last"] = {name: bool(good) for name, good in results.items()}
    state["checked"] = now
    return state, events


def send(event, notify):
    payload = json.dumps(event)
    flags = {"creationflags": 0x08000000} if os.name == "nt" else {}
    kit = os.environ.get("CRESSET_NOTIFY", os.path.expanduser("~/.cresset/cresset_notify.py"))
    if os.path.isfile(kit):
        cmd = [sys.executable, kit, "send", "--sender", "cogitator-watch", "--host", platform.node() or "this machine",
               "--component", "prompt-guard", "--class", event["class"], "--severity", event["severity"],
               "--title", event["title"], "--description", event["description"], "--fingerprint", event["fingerprint"]]
        if event.get("recovers"):
            cmd += ["--recovers", event["recovers"]]
        try:
            result = subprocess.run(cmd, check=False, timeout=60, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **flags)
            if result.returncode == 0:
                return
        except (OSError, subprocess.TimeoutExpired):
            pass
    if notify:
        try:
            result = subprocess.run(notify, input=payload.encode(), shell=True, check=False, timeout=60, **flags)
            if result.returncode == 0:
                return
        except (OSError, subprocess.TimeoutExpired):
            pass
    print(payload, file=sys.stderr)


def main():
    bases = [b.strip() for b in os.environ.get("CLASSIFIER_WATCH_BASES", "").split(",") if b.strip()]
    key = os.environ.get("CLASSIFIER_WATCH_KEY", "")
    if not bases or not key:
        print("CLASSIFIER_WATCH_BASES and CLASSIFIER_WATCH_KEY are required", file=sys.stderr)
        return 2
    path = os.environ.get("CLASSIFIER_WATCH_STATE", os.path.join(os.path.dirname(os.path.abspath(__file__)), "classifier-watch-state.json"))
    try:
        with open(path) as f:
            state = json.load(f)
    except (OSError, ValueError):
        state = {}
    results = {base: probe(base, key) for base in bases}
    state, events = step(state, results, time.time())
    for event in events:
        send(event, os.environ.get("CLASSIFIER_WATCH_NOTIFY"))
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(state, f)
    os.replace(tmp, path)
    print(json.dumps({"results": results, "sent": [e["title"] for e in events]}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
