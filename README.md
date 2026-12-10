# Cogitator

[![Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](LICENSE) [![Rust 1.98+](https://img.shields.io/badge/rust-1.98%2B-93450a)](Cargo.toml)

Cogitator is a host for local AI models on computers you own. It installs models, starts and stops the programs that serve them, and gives every client one API. When one computer is busy, out of memory, or turned off, the request goes to another computer that can answer it.

A client names a role, such as `summarize`, `describe`, or `embed`. A role is an ordered list of models. The first model that can serve the request does, and the answer names the model and the computer that served it.

## Contents

- [Quick start](#quick-start).
- [How a request moves](#how-a-request-moves).
- [Further reading](#further-reading).
- [Terms](#terms).
- [The gateway](#the-gateway).
- [Image edits](#image-edits).
- [Still unfinished](#still-unfinished).

## Quick start

You need Rust 1.98 or newer. That floor is `rust-version` in [Cargo.toml](Cargo.toml).

```sh
cargo build --release --locked
cargo run --release --locked -- init --name this-machine
cargo run --release --locked -- serve
```

The built program is `target/release/cogitator` (`cogitator.exe` on Windows). `init` writes a config for this computer. On macOS it also writes a launchd file, and on Linux it writes a systemd unit file next to the config. `serve` runs the agent and the gateway in one process. `check` reads the config and exits. `keys new <name>` makes a key for a client or for another computer.

> [!NOTE]
> The gateway listens on `127.0.0.1:8470` until you change it. Open that address in a browser for the cabinet, which shows the computers, the loaded models, the memory ledger, and recent requests.

> [!WARNING]
> Other computers cannot reach a gateway that listens only on this machine. Pass `--listen 0.0.0.0:8470` to `init` when peers should call it, and give those peers a key. The [fleet](docs/fleet.md) page covers the config.

`cogitator service install` registers a systemd unit on Linux and needs sudo. On Windows, [packaging/windows/install-task.ps1](packaging/windows/install-task.ps1) registers a scheduled task for an install that already lives under `%LOCALAPPDATA%\Cogitator`. On Bazzite, start from [packaging/bazzite/INSTRUCTIONS.txt](packaging/bazzite/INSTRUCTIONS.txt).

## How a request moves

Each computer runs one Cogitator process. That process supervises engines, which are ordinary programs: llama.cpp for text, vision, and embeddings, a speech engine for transcription, and any other service you configure. Every engine has a memory cost, a priority, and an idle timeout. A request for a model that is not loaded starts its engine and unloads idle engines when the memory ledger needs the room.

Computers list each other as peers and call each other's gateways with a key. There is no central server. Any computer can be down, and the rest keep working.

```mermaid
flowchart LR
  client[Client] --> gateway[Gateway]
  gateway --> chain[Role chain]
  chain --> local[Local engine]
  chain --> peer[Peer gateway]
  local --> ledger[Memory ledger]
  peer --> remote[Engine on another computer]
```

The ledger's budget is the smaller of `cap_percent` of `total_mb` and `total_mb` minus `floor_mb`. A closed gate, a full ledger, or a peer that does not answer moves the request to the next model in the chain. [Balancing](docs/balancing.md) and [eviction](docs/eviction.md) spell out the order.

## Further reading

| Page | What it covers |
| --- | --- |
| [Fleet](docs/fleet.md) | Peers, roles, chains, and what happens when a link fails. |
| [Balancing](docs/balancing.md) | Which computer answers, and how callers are ranked. |
| [Eviction](docs/eviction.md) | What gets unloaded, in what order, and the gate rules. |
| [Job ledger](docs/job-ledger.md) | The durable record of requests, media jobs, installs, and downloads. |
| [Reading pages](docs/read.md) | Turning page and region images into Markdown. |
| [Bench](docs/bench.md) | Comparing models on the same inputs. |
| [Labcage](docs/labcage.md) | A sandbox for agent runs on edited-weights models. |
| [Source clients](crates/cogitator/sources.md) | Hugging Face and Civitai lookups. |
| [Model profiles](crates/cogitator/PROFILES.md) | The profile record for a model. |
| [Engines](engines/audio8/README.md) | Notes for the Python engines that ship in this tree. The other two are [paradee](engines/paradee/README.md) and [unlimited-ocr-2](engines/unlimited-ocr-2/README.md). |

## License

Cogitator is licensed under the Apache License 2.0. See [LICENSE](LICENSE). To report a vulnerability, see [SECURITY.md](SECURITY.md). To send a change, see [CONTRIBUTING.md](CONTRIBUTING.md).

<details>
<summary>Terms</summary>

## Terms

- **Engine**: one supervised model or service process.
- **Role**: a name clients use, with an ordered chain of models.
- **Chain member**: a local model id, or `model@peer` for a model on another computer.
- **Ledger**: the memory book of what is loaded and what each engine costs.
- **Gate**: a rule that keeps a desktop GPU free for the person at the computer. It closes for a running game, for an owner pause, and for background work while the keyboard or mouse is in use.
- **Resident engine**: always on, restarted by a watchdog, never unloaded for idleness.
- **Elastic engine**: a guest on a shared device that counts zero on the ledger and steps aside when its own gate reports the GPU busy.
- **Warm engine**: kept loaded while memory is free, and the first to give way to a newcomer.
- **Caller class**: interactive, normal, or low (background). The class decides who may evict whom.

</details>

<details>
<summary>The gateway</summary>

## The gateway

The gateway speaks the OpenAI API at `/v1/chat/completions`, `/v1/embeddings`, and `/v1/audio/transcriptions`, plus a management API under `/api/v1`. A cabinet web page on the same port shows the fleet, the loaded models, the memory ledger, and a log of recent requests.

Roles and peers can be given to `init` or written in the config file. A peer needs at least one `http://` or `https://` address. [Fleet](docs/fleet.md) has the tables.

</details>

<details>
<summary>Image edits</summary>

## Image edits

`POST /api/v1/media/jobs` accepts a prompt and 1 to 4 input images for an image model configured with `[[sd.models]] edit = true`:

```json
{"task":"edit","prompt":"Change the sky to sunset","model":"qwen-edit","images":["<base64 or data URL>"],"steps":8,"seed":42}
```

Each image must contain valid base64, either by itself or after a `data:image/png;base64,` or `data:image/jpeg;base64,` prefix, and decode to at most 12 MiB. Optional `width` and `height` must be multiples of 16 from 256 to 2048. Each omitted dimension comes from the first input's PNG or JPEG header, rounded to the nearest multiple of 16 (ties round up) and clamped to that range. Unreadable headers default to 1024 square. Optional `steps` must be from 1 to 50. An omitted value uses the model's setting or 4. Optional `seed` is a non-negative integer. An omitted value gets a random seed.

The response is HTTP 202 with a `Location: /api/v1/media/jobs/<id>` header and a job object: `{"id":"mj_<id>","task":"edit","inputs":1,"state":"queued","created":<unix_seconds>,"updated":<unix_seconds>,"files":[]}`. Job views report the input count without the input bytes. Callers poll that location. Completed jobs list files with `index`, `name`, `bytes`, `content_type`, and `url`, and include `provenance`. Callers download each file from its `url`. Input images persist with the job across restarts and are deleted with its expired results.

Invalid images, empty or missing `images`, more than 4 inputs, and `images` on a `create` job return HTTP 400 with `{"error":{"code":"invalid_request","type":"cogitator_error","message":"..."}}`. An edit without a named sd model returns `edit jobs need an image-edit model; pick one with "model"`. A model without edit support returns `model <name> cannot edit images`. ComfyUI has no edit recipe.

`GET /api/v1/media/models` includes configured sd models as `{"name":"qwen-edit","kind":"image","engine":"sd","edit":true}` alongside the existing scanned files. Each `[[sd.models]]` entry can also set `scheduler = "discrete"` and `sigmas = [1.0, 0.5, 0.0]`. Those settings become `sample_params.scheduler` and `sample_params.custom_sigmas` in the sd-server request. A custom sigma schedule must contain 2 to 1001 finite non-negative values. The `edit` setting defaults to false. The two sampling settings default to the server's values.

</details>

### Notifications

Share requests appear under Sharing in the cabinet. If the configured relay does not accept the notice, the gateway shows a desktop notice on Windows and writes a notice to its local log on other platforms. The optional `on_share_request` setting is a top-level TOML array containing an executable and its fixed arguments. The gateway runs the hook for every request, regardless of relay delivery, and appends the requester's name and requested grant as two arguments. A nonempty `COGITATOR_NO_NOTIFY` disables both notices and the hook.

The classifier watch at `tools/classifier-watch/watch.py` writes outage and recovery events as JSON to stderr when no command hook is configured. The `CLASSIFIER_WATCH_NOTIFY` environment variable supplies a command that reads one event as JSON on stdin.

<details>
<summary>Still unfinished</summary>

## Still unfinished

The cabinet has Fleet, Models, Discover, Media, Roles, Sharing, and Activity. It has no Keys tab. Keys are made with `cogitator keys`. The Activity page is the request log, and that log is held in memory (the last 5000 requests). The [job ledger](docs/job-ledger.md) is the record that survives a restart.

The tray icon is Windows only. The program's own error says the macOS menu bar is not built yet.

</details>
