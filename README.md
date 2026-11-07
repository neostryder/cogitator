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

## Reading further

- [Fleet](docs/fleet.md): the machines, peers, roles, and what happens when a link in a chain fails.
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
