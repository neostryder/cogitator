# Cogitator

Cogitator runs local AI models for a set of machines and gives them one API. It installs models, starts and stops the engines that serve them, decides what fits in memory, and sends each request to the machine that can answer it.

Clients ask for a role, such as `summarize`, `describe`, or `embed`, never for a specific model. A role is an ordered chain of models, and the first one that can serve the request does. When a machine is busy, out of memory, or gone, the request moves to the next link, which may be on another machine. The answer says which model and machine served it.

## How it works

Each machine runs an agent and a gateway in one process. The gateway speaks the OpenAI API (`/v1/chat/completions`, `/v1/embeddings`, `/v1/audio/transcriptions`) and a management API under `/api/v1`. A cabinet web page on the same port shows the fleet, the loaded models, the memory ledger, and a log of recent requests.

The agent supervises engines, which are ordinary processes: llama.cpp for text, vision, and embeddings, a speech engine for transcription, and other services such as Laya. Every engine has a memory cost on the ledger, a priority, and an idle timeout. A request for a model that is not loaded starts its engine, evicting idle ones if the memory is needed.

Machines list each other as peers and call each other's gateways with a key. There is no central server. Any machine can be down, and the rest keep working.

## Terms

- **Engine**: one supervised model or service process.
- **Role**: a name clients use, with an ordered chain of models.
- **Chain member**: a local model id, or `model@peer` for a model on another machine.
- **Ledger**: the memory book of what is loaded and what each engine costs. Its budget is the smaller of `cap_percent` of `total_mb` and `total_mb` minus `floor_mb`.
- **Gate**: a rule that keeps a desktop GPU free for whoever is at the machine. It closes for a running game, for an owner pause, and for background work while the keyboard or mouse is in use.
- **Resident engine**: always on, restarted by a watchdog, never unloaded for idleness.
- **Elastic engine**: a guest on a shared device that counts zero on the ledger and steps aside when its own gate reports the GPU busy.
- **Warm engine**: kept loaded while memory is free, and the first to give way to a newcomer.
- **Caller class**: interactive, normal, or low (background). The class decides who may evict whom.

## Setup

`cogitator init` writes a config for the machine, including a launchd file on macOS. `cogitator check` validates it, `cogitator serve` runs the agent and gateway, and `cogitator service` installs it to start with the machine. Keys are made with `cogitator keys`. Roles and peers can be given to `init` or written in the config file.

Set `CRESSET_CLIENT_PATH` to the absolute path of the installed Node client kit to send load gate notices through Cresset. Set `cogitator-toasts` to `cresset` in the kit config, with a Cresset URL and a usable credential. The `both` mode also sends to Cresset first. The local notice runs only when Cresset is unconfigured or fails to acknowledge the alert. Failed Cresset attempts are never queued for retry. The receipt excludes the notice body. Video memory pressure uses tier 3, and other load gate notices use tier 4.

## Image edits

`POST /api/v1/media/jobs` accepts a prompt and 1 to 4 input images for an image model configured with `[[sd.models]] edit = true`:

```json
{"task":"edit","prompt":"Change the sky to sunset","model":"qwen-edit","images":["<base64 or data URL>"],"steps":8,"seed":42}
```

Each image must contain valid base64, either by itself or after a `data:image/png;base64,` or `data:image/jpeg;base64,` prefix, and decode to at most 12 MiB. Optional `width` and `height` must be multiples of 16 from 256 to 2048. Each omitted dimension comes from the first input's PNG or JPEG header, rounded to the nearest multiple of 16 (ties round up) and clamped to that range. Unreadable headers default to 1024 square. Optional `steps` must be from 1 to 50; an omitted value uses the model's setting or 4. Optional `seed` is a non-negative integer; an omitted value gets a random seed.

The response is HTTP 202 with a `Location: /api/v1/media/jobs/<id>` header and a job object: `{"id":"mj_<id>","task":"edit","inputs":1,"state":"queued","created":<unix_seconds>,"updated":<unix_seconds>,"files":[]}`. Job views report the input count without the input bytes. Callers poll that location; completed jobs list files with `index`, `name`, `bytes`, `content_type`, and `url`, and include `provenance`. Callers download each file from its `url`. Input images persist with the job across restarts and are deleted with its expired results.

Invalid images, empty or missing `images`, more than 4 inputs, and `images` on a `create` job return HTTP 400 with `{"error":{"code":"invalid_request","type":"cogitator_error","message":"..."}}`. An edit without a named sd model returns `edit jobs need an image-edit model; pick one with "model"`. A model without edit support returns `model <name> cannot edit images`. ComfyUI has no edit recipe.

`GET /api/v1/media/models` includes configured sd models as `{"name":"qwen-edit","kind":"image","engine":"sd","edit":true}` alongside the existing scanned files. Each `[[sd.models]]` entry can also set `scheduler = "discrete"` and `sigmas = [1.0, 0.5, 0.0]`; these become `sample_params.scheduler` and `sample_params.custom_sigmas` in the sd-server request. A custom sigma schedule must contain 2 to 1001 finite non-negative values. The `edit` setting defaults to false; the two sampling settings default to the server's values.

## Reading further

- [Fleet](docs/fleet.md): peers, roles, and what happens when a link in a chain fails.
- [Job ledger](docs/job-ledger.md): the durable metadata feed that records requests, media jobs, model operations, installs, and downloads.
- [Balancing](docs/balancing.md): how requests are spread and how callers are ranked.
- [Eviction](docs/eviction.md): what gets unloaded, in what order, and the gate rules.
- [Bench](docs/bench.md): comparing models of any type on the same inputs, and reading the results.
- [Labcage](docs/labcage.md): the sandbox for agent runs on edited-weights models, with a scoped proxy and a per-run key.

## Known gaps

- The gate has not had a play-test on the main desktop.
- The cabinet has no Keys or Logs tabs yet.
- The Activity request log is held in memory, while the job ledger survives a restart.
- The tray has no macOS menu bar version.
- Laya holds about 5.9 GB outside the gate.

## License

Cogitator is licensed under the Apache License 2.0. See [LICENSE](LICENSE).
