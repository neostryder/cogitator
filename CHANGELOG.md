# Changelog

## Unreleased

- Updated the libraries used for icon rendering, zip archives, and the audio8, paradee, and unlimited-ocr-2 engines. PyTorch stays at its current version to keep GPU support on Windows.
- Roles accept `body_defaults`, request fields filled in when the caller leaves them out. `cogitator init` uses this to turn thinking off for the `describe` role.
- A role no longer passes on an empty chat answer. The next model in the chain is tried, and if none returns text the request fails with 502 `empty_reply`. Before this, a thinking model could return HTTP 200 with no text.
- Long embedding arrays split across machines are now handed out in batches of 32, so one slow machine no longer holds back the whole request.
- AI agents can request, list, renew, and release memory leases through the MCP server, so local models make room for GPU work and load again afterward.
- `cogitator lease -- <program>` runs a program with borrowed memory and releases the lease when the program exits. The program needs no code changes.
- The Windows tray menu shows who holds a memory lease and how long is left, and can end it. It also lists the models that loaded again after a lease.
- A refused lease request names other machines in the fleet with enough room. The ledger view now lists leases, engines waiting to load again, and `lendable_mb`, the video memory a new lease could be given.
- Another program can borrow video and system memory with a memory lease (`POST /api/v1/lease`), then renew, shrink, or release it. The engines unloaded for a lease load again after it ends. See `docs/leases.md`.
- Refusals and gate status now name the programs holding memory on Linux with an NVIDIA card and on macOS, as they do on Windows. On a Mac, leases and engines, including CPU-only ones, now draw on a single memory pool that is counted once.
- The web console shows a "Memory leases" panel on the machine's page, with a button to end a lease and a list of engines waiting to load again.
- On Windows, a machine with a `[gate]` table refuses to load an engine when the system can commit less than `commit_floor_mb` of memory (default 2048; 0 turns the check off).
- Cogitator reads ComfyUI's queue for jobs that other programs sent directly, and does not unload its media engine for memory pressure, idle timeout, or a lease while such jobs run. A game still takes the card.
- Per-program video memory figures on Windows come from the "Local Usage" counter. The "Dedicated Usage" counter used before could report impossible figures.
- An elastic engine can set `stays_up = true` to keep running through a game or a pause. Its own load gate steps aside and forwards requests to other servers, so its port keeps answering.
- Cogitator is released under the Apache License 2.0.
- Bazzite setup defaults to the `cogitator` account and requires the local IPv4 subnet in `LAN`.
- Test servers bind to `127.0.0.1`, and integration fixtures suppress desktop notices and notification commands.
- Share requests support a desktop notice, a local log, and an optional command hook. The classifier watch can write outage and recovery events to stderr or pass them to a command hook.
- Share request command hooks run even when the notification relay accepts the notice.
- Invite redemption recognizes both forms of loopback addresses when proxy IP trust is enabled.
- Labcage limits gateway access to the selected role or model, binds its listeners to the internal network, and keeps the per-run key out of state files. Failed key revocations can be retried.
- The classifier watcher rejects probe redirects and logs events when its notification command fails. The figure benchmark uses an explicit key file or `COGITATOR_KEY_FILE` and keeps the key off redirected requests.
- Dependabot auto-merge requires a successful check for the pull request's current head commit.
- The quick start shows how to create a local config, sign in to the cabinet, and install a first model.
- An elastic engine such as Laya that answers 503 because other programs hold the video memory now gets room: a request that is not low class unloads every idle model, warm ones included, waits up to 40 seconds for the engine to report ready, and sends the request again. Warm models load again after the usual 15-minute hold. A guest that stepped aside for any other reason, such as a game, frees nothing.

- Resident engines reserve memory while down, configuration checks report resident and warm capacity, and warm status explains why an engine waits.
- Passthrough services try configured peer backups after local load or connection failures and report which peer served the request.

- Cogitator now serves a durable job metadata feed and individual job snapshots, both requiring manage scope. The feed covers requests, media jobs, model loads and evictions, installs, and downloads, and includes caller stamps, local summaries, retry links, and transient progress.
- Share keys restrict gateway access to selected inference and media routes, with a Low or Normal class per model. The share CLI mints join bundles, and the manage API lists shares and replaces their model lists.
