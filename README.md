# Cogitator

[![Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](LICENSE) [![Rust 1.98+](https://img.shields.io/badge/rust-1.98%2B-93450a)](Cargo.toml)

Cogitator is a host for local AI models on computers you own. It installs models, starts and stops the programs that serve them, and gives every client one API. When one computer is busy, out of memory, or turned off, the request goes to another computer that can answer it.

A client can ask for a model by name or use a role such as `summarize`. A role lists models in order of preference. Cogitator tries them as capacity and availability allow, and names the model and computer that answered.

## Contents

- [Quick start](#quick-start).
- [How a request moves](#how-a-request-moves).
- [Further reading](#further-reading).
- [Terms](#terms).
- [The gateway](#the-gateway).
- [Notifications](#notifications).
- [Image edits](#image-edits).
- [Still unfinished](#still-unfinished).

## Quick start

You need Rust 1.98 or newer. Run these commands from the repository root. They create a local config under `target/cogitator-local` and print a management key for the web interface.

```sh
cargo build --release --locked --workspace
cargo run --release --locked --bin cogitator -- init --home target/cogitator-local --name this-machine
cargo run --release --locked --bin cogitator -- --config target/cogitator-local/cogitator.toml keys new local-cabinet --scope manage
cargo run --release --locked --bin cogitator -- --config target/cogitator-local/cogitator.toml serve
```

Open `http://127.0.0.1:8470` and enter the management key. The web interface, called the cabinet, shows loaded models, memory use, and recent requests. Keep the key private. Cogitator prints it only when it creates it.

The built program is `target/release/cogitator` (`target/release/cogitator.exe` on Windows). Use `--config target/cogitator-local/cogitator.toml` with its commands. `check` validates the config and exits. A fresh config has no downloaded models or running engines. To try a text model, stop `serve`, then run the engine and model installs using the same config. The example model needs a ledger budget of at least 4000 MB and a compatible engine build.

```sh
cargo run --release --locked --bin cogitator -- --config target/cogitator-local/cogitator.toml engines install llama-cpp
cargo run --release --locked --bin cogitator -- --config target/cogitator-local/cogitator.toml models pull gemma-4-e2b-it-qat
```

Start `serve` again. Clients can list models at `/v1/models` and use `gemma-4-e2b-it-qat` as the `model` value for `/v1/chat/completions`. Use `keys new <name> --scope infer` with the same config to create a key for a client that only needs inference access.

> [!WARNING]
> The default listener accepts connections only from this machine. To accept peer traffic, set `listen` to an address on your private network, restrict access with a firewall, and give each peer a key. See [fleet setup](docs/fleet.md).

For a persistent install, `init` without `--home` uses `%LOCALAPPDATA%/Cogitator` on Windows, `~/Library/Application Support/Cogitator` on macOS, or `$XDG_DATA_HOME/cogitator` on Linux (`~/.local/share/cogitator` if `XDG_DATA_HOME` is unset). It prints the config path and creates a service file on macOS or Linux. On Linux, `cogitator --config <path> service install` enables and starts the systemd service and needs sudo. On Windows, [packaging/windows/install-task.ps1](packaging/windows/install-task.ps1) registers a task for an install under `%LOCALAPPDATA%/Cogitator`. On Bazzite, see [packaging/bazzite/INSTRUCTIONS.txt](packaging/bazzite/INSTRUCTIONS.txt).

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

The classifier watcher at `tools/classifier-watch/watch.py` probes the gateway bases in `CLASSIFIER_WATCH_BASES`, using `CLASSIFIER_WATCH_KEY`. Supply the final gateway URLs, ending in `/v1/cogitator`, because redirects count as failed checks. A scheduled run checks each base once. The watcher reports an outage after three consecutive rounds with no successful checks, and reports recovery when a node answers again. The optional `CLASSIFIER_WATCH_NOTIFY` command reads one event as JSON on stdin. The watcher writes undelivered events as JSON to stderr. Set `CLASSIFIER_WATCH_STATE` to choose the state file path.

<details>
<summary>Still unfinished</summary>

## Still unfinished

The cabinet has Fleet, Models, Discover, Media, Roles, Sharing, and Activity. It has no Keys tab. Keys are made with `cogitator keys`. The Activity page is the request log, and that log is held in memory (the last 5000 requests). The [job ledger](docs/job-ledger.md) is the record that survives a restart.

The tray icon is Windows only. The program's own error says the macOS menu bar is not built yet.

</details>
