# Running edited-weights models in the labcage

`tools/labcage/labcage.sh` runs a sandbox for agent runs that use abliterated (safety-edited) models for defensive security research on apps you run. It works with podman or docker and uses podman when both are installed. It has been tested on Windows with Docker Desktop (WSL2 backend) and on Bazzite (Fedora, rootless podman 6, SELinux).

An abliterated model has had its refusal behavior edited out of the weights, so its output is treated as untrusted. Nothing screens what such a model writes or runs, and the container is the control.

## Contents

- [Engines](#engines).
- [Commands](#commands).
- [Containers](#containers).
- [The key](#the-key).
- [Scope](#scope).
- [Agent image](#agent-image).
- [Verify](#verify).
- [Environment variables](#environment-variables).
- [Limits](#limits).
- [Platform notes](#platform-notes).

## Engines

`labcage.sh up` defaults to the role name `lab-agent`. Point that role at the edited-weights models you want the cage to use, and keep those engines gated. The agent reaches them only through the Cogitator gateway, like any other role. Limit each model's `uses` list to the roles the cage should call, so another role does not pick the model up by accident.

## Commands

Run `labcage.sh build` once to build the agent image, and again after a version bump. `labcage.sh up [role|model]` starts the cage with a fresh key. The default role is `lab-agent`. `verify` runs the isolation checks described below, `shell` opens a shell, `agent` starts an interactive session, and `scope` prints the scope file. `down` stops the containers and revokes the key. If revocation fails, the script keeps the key's name so `down` can retry.

## Containers

`lab-agent` runs on the internal network, `labnet`. It runs as a non-root user (uid 10001) with every Linux capability dropped, a read-only root filesystem, a process limit of 512, 6 GB of memory, and 4 CPUs. It holds its own per-run key. The `lab-gw` TCP forwarder and `lab-proxy` Squid proxy listen on `labnet` and use `labout` for outbound connections. The forwarder connects to the Cogitator gateway on the host (port 8470 by default). `lab-target` exists only in self-test mode.

## The key

Running `up` creates a `share` key for the selected role or model with class `low`. The ID must contain no commas or control characters. That class makes the cage wait for capacity and prevents it from evicting other work. The key cannot call management, install, or passthrough service endpoints. The script passes the key to the container through its environment without writing it to a cage state file. Anyone who can inspect the container through the runtime can read its environment. The key stays valid until it is revoked.

## Scope

`tools/labcage/scope.txt` holds one `host:port` line per allowed target. The proxy checks the destination and port, and the `scan` and `pwbrowse` helpers also check the scope file before starting. `host.docker.internal` is the runtime's route back to the host. A service that listens only on the host's loopback interface may be unreachable through that route, depending on the runtime. Add only apps you run, and run `up` again after editing the file. The shipped file has no active entries.

## Agent image

The image uses Node.js 24 on Debian Bookworm slim. It includes Playwright 1.65.0 with Chromium, Nuclei 3.11.1, `scan`, `pwbrowse`, curl, git, Python 3, jq, and ripgrep. The build downloads the current Nuclei templates and records their commit in `/opt/nuclei-templates.commit`. The generated `opencode.json` uses the per-run key and disables automatic updates and sharing.

## Verify

`labcage.sh verify` requires a running cage and exits nonzero if a check fails. It checks that the gateway accepts the cage key, that direct internet connections and DNS lookups fail, and that the proxy rejects an out-of-scope host and port. It also checks the container's environment, read-only root filesystem, and dropped capabilities, and confirms that `scan` refuses an out-of-scope target. If the scope has entries, its last target must return a successful HTTP response through the proxy. Set `LABCAGE_SELFTEST=1` when running `up` to add a throwaway web server on `labout`. This gives the allow check a target and checks that the forwarder and proxy refuse connections from `labout`.

## Environment variables

`LABCAGE_RUNTIME` selects podman or docker. `LABCAGE_COGITATOR` is the path to the Cogitator executable, and `LABCAGE_COGITATOR_CONFIG` selects the config file used to create and revoke keys. `LABCAGE_GATEWAY_PORT` defaults to 8470 and must match the running gateway's `listen` port. The gateway must accept connections from the runtime's host address. `LABCAGE_SELFTEST` turns on self-test mode as described above.

## Limits

The cage limits network access through its proxy and forwarder. The proxy decides by host and port and cannot inspect encrypted HTTPS contents. The host firewall must also restrict services reachable from the container networks. Treat everything written to `tools/labcage/work`, which is mounted at `/work`, as untrusted. Scan only apps you run.

## Platform notes

On an SELinux host the mounts get the `z` label. On Docker Desktop the proxy container runs with IPv6 disabled, because Docker Desktop maps host.docker.internal to an IPv6 address the proxy cannot reach and squid tries that address first. Debian package downloads switch to https inside the build because some networks rewrite plain-http downloads.
