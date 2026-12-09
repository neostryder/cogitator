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

Run `labcage.sh build` once to build the agent image, and again after a version bump. `labcage.sh up [role]` starts the cage with a fresh key, and the role defaults to lab-agent. `verify` runs the isolation checks described below, `shell` opens a shell, `agent` runs OpenCode in the agent container, and `scope` prints the scope file. `down` stops everything and revokes the key.

## Containers

`lab-agent` runs on an internal network, `labnet`, that has no route out. It runs as a non-root user (uid 10001) with every Linux capability dropped, a read-only root filesystem, a process limit of 512, 6 GB of memory, and 4 CPUs. It holds no secrets except its own per-run key. `lab-gw` is a plain TCP forwarder (socat) that carries only the gateway port (8470) from the cage to Cogitator on the host. `lab-proxy` is a squid proxy attached to both networks and is the only way out. `lab-target` exists only in self-test mode.

## The key

Running `up` creates a key with `cogitator keys new lab-<date>-<time> --scope infer --class low`. The key can run inference, and it cannot make admin or install calls. Class low means the cage waits for the gate instead of evicting other work. The key lives in a mode-0600 file in the state folder and is never printed, and it stays valid until `down` revokes it.

## Scope

`tools/labcage/scope.txt` holds one `host:port` line per allowed target. The proxy allows exactly those pairs and denies everything else, including other hosts and the same host on other ports. The helpers `scan` (Nuclei 3.11.1 with a pinned clone of the nuclei-templates repo) and `pwbrowse` (Playwright 1.65.0 Chromium) refuse any target that is not in the file, so the scope is checked twice. `host.docker.internal` means the machine the cage runs on, so `host.docker.internal:8080` is `localhost:8080` on that machine. Add only apps you run, and run `up` again after editing the file. The shipped file has no active entries.

## Agent image

The agent image is node 24 on Debian bookworm slim with OpenCode 1.19.5 (MIT) as the agent loop, Playwright 1.65.0 with Chromium, Nuclei 3.11.1 (MIT) with its templates, `scan`, `pwbrowse`, curl, git, python3, jq, and ripgrep. OpenCode talks to Cogitator through lab-gw using the per-run key and a generated opencode.json with autoupdate off and sharing disabled.

## Verify

`labcage.sh verify` runs ten checks and exits nonzero if any of them fails. It confirms that the model gateway answers through lab-gw, that direct internet access has no route, that direct DNS for the internet fails, that the proxy refuses an out-of-scope host, that the proxy refuses a scoped host on a wrong port, that the agent holds no cloud or host secrets, that the root filesystem is read-only, that the agent has no capabilities, that the proxy allows a scoped host, and that `scan` refuses a target outside the scope. It does not run if the agent container is not up, and the allow check needs at least one scope entry. Set `LABCAGE_SELFTEST=1` when running `up` to start a throwaway web server container and add it to the scope, which gives the allow check a target without exposing anything on the machine.

## Environment variables

`LABCAGE_RUNTIME` selects podman or docker. `LABCAGE_COGITATOR` is the path of the cogitator binary, and `LABCAGE_COGITATOR_CONFIG` is the config file to use. `LABCAGE_GATEWAY_PORT` sets the gateway port and defaults to 8470. `LABCAGE_SELFTEST` turns on self-test mode as described above.

## Limits

The cage controls what the agent can reach. It does not control what the agent writes inside its work folder, `tools/labcage/work`, which is mounted at /work. Anything an edited model produces is untrusted and has to be read before it is used anywhere else. The proxy does not inspect HTTPS contents and allows or denies only by host and port. Scan only apps you run.

## Platform notes

On an SELinux host the mounts get the `z` label. On Docker Desktop the proxy container runs with IPv6 disabled, because Docker Desktop maps host.docker.internal to an IPv6 address the proxy cannot reach and squid tries that address first. Debian package downloads switch to https inside the build because some networks rewrite plain-http downloads.
