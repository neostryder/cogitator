# Memory leases

A memory lease lets another program borrow video memory, system memory, or both from the machine Cogitator runs on. Cogitator unloads as many engines as the request needs, answers once the memory is measured free, and keeps new loads out of the leased video memory. When the lease ends, the engines that were unloaded for it load again.

## Contents

- [Requesting a lease](#requesting-a-lease).
- [Answers and refusals](#answers-and-refusals).
- [Renewing or shrinking a lease](#renewing-or-shrinking-a-lease).
- [Releasing a lease](#releasing-a-lease).
- [Listing leases](#listing-leases).
- [Using a lease from an AI agent](#using-a-lease-from-an-ai-agent).
- [Running a program under a lease](#running-a-program-under-a-lease).
- [What gets unloaded](#what-gets-unloaded).
- [While a lease is held](#while-a-lease-is-held).
- [How engines are restored](#how-engines-are-restored).
- [Lease, yield, unload, or pause](#lease-yield-unload-or-pause).
- [Configuration](#configuration).
- [The web console](#the-web-console).
- [The Windows tray icon](#the-windows-tray-icon).

## Requesting a lease

Send `POST /api/v1/lease` with the name of the program and the memory it needs. Every lease endpoint needs a manage key, sent as `Authorization: Bearer <key>`.

```bash
curl -X POST http://127.0.0.1:8470/api/v1/lease \
  -H "Authorization: Bearer $COGITATOR_KEY" \
  -H "Content-Type: application/json" \
  -d '{"holder": "Video render", "vram_mb": 12000, "ram_mb": 16000, "reason": "Rendering a clip", "ttl_secs": 1800, "wait_secs": 60}'
```

The body is JSON, and unknown fields are rejected. At least one of `vram_mb` and `ram_mb` must be above 0.

| Field | Required | Meaning |
| --- | --- | --- |
| `holder` | Yes | Who is asking, as a person would recognize it. 1 to 80 characters on one line. Shown in the web console. |
| `vram_mb` | One of the two | Video memory in MB that the program needs on top of what it already holds. |
| `ram_mb` | One of the two | System memory in MB that must be available when the lease is granted. |
| `reason` | No | Why the memory is needed. Up to 200 characters on one line. Shown in the web console. |
| `ttl_secs` | No | Time limit in seconds. Default 600, capped at `max_hold_secs` (14400). |
| `wait_secs` | No | How long Cogitator keeps trying, once a second, before refusing. Default 0, capped at `max_wait_secs` (600). |
| `pid` | No | A process id on the same machine. The lease ends when that process exits. |
| `keep` | No | A list of engine ids to leave loaded. |

The HTTP request stays open while it waits, so set the client's timeout longer than `wait_secs`. If the client hangs up before the answer arrives, its lease is released.

Set `pid` when the program might crash or be closed before it can release the lease. Without it, the lease of a program that has gone away lasts until its time limit. A `pid` that is not running on the gateway's machine is rejected with `bad_request`.

```mermaid
stateDiagram-v2
    [*] --> Freeing: request
    Freeing --> Refused: memory cannot be freed
    Freeing --> Held: memory measured free
    Held --> Held: renew or shrink
    Held --> Restoring: release, expiry, or process exit
    Restoring --> [*]: engines loaded again
    Refused --> [*]
```

## Answers and refusals

A granted request returns 200 with the lease. Keep the `id`, since renewing and releasing both need it. On a machine without GPU sensors, Cogitator goes by its memory ledger instead of a measurement.

| Field | Meaning |
| --- | --- |
| `id` | The lease id. |
| `holder`, `reason`, `vram_mb`, `ram_mb`, `pid`, `keep` | The details of the request. |
| `created`, `expires` | Start and end of the lease in Unix seconds. |
| `evicted` | The ids of the engines unloaded for the lease. |
| `granted` | `true`. |

Errors use these codes:

| Status | Code | Meaning |
| --- | --- | --- |
| 400 | `bad_request` | The body is not valid. |
| 404 | `lease_not_found` | The lease to renew or release is not held. |
| 409 | `lease_refused` | The lease cannot be granted. The message says why, and `Retry-After` is 30. |

A `lease_refused` answer also carries `error.holders`, a list of the programs holding the most video memory as `{name, mb}`. The list is filled on Windows, on Linux with an NVIDIA card, and on macOS, where it goes by each program's resident memory. It is empty on Linux with any other GPU and when Cogitator runs inside a Linux container.

A request is refused while a game is running or an owner pause holds. A request that plainly cannot be met unloads nothing. The exception is a job that starts on an engine while memory is being freed: the job runs to its end, and the request may be refused after other engines were already unloaded. Those engines load again.

When other machines in the fleet could lend the requested video memory right now, a refusal names them in `error.elsewhere`. Each entry has the machine's name, its url, and `lendable_mb`, with the most room first. To run the job on one of them, point `COGITATOR_URL` at its url and use a key that machine accepts. A machine is named only if the fleet config holds that peer's manage key and the peer runs a version that reports `lendable_mb`.

`lendable_mb` is the video memory a new lease could be given at that moment, counting engines that could be unloaded for it. It is 0 during a game or an owner pause. On a Mac, it describes the single pool shared by video and system memory. The figure is an estimate, and a job sent straight to an engine can lower it before your request arrives.

## Renewing or shrinking a lease

Send `POST /api/v1/lease/{id}/renew` before the lease expires to extend it, shrink it, or both.

| Field | Meaning |
| --- | --- |
| `ttl_secs` | The new time limit in seconds, counted from now. Default 600. |
| `vram_mb` | A smaller video memory figure, which gives the difference back. |

A lease cannot grow. To get more memory, request a second lease.

The total time from creation is capped at `max_hold_secs`, after which renewal is refused. Renewal is also refused while a game runs or an owner pause holds.

## Releasing a lease

Free the memory in your own program first, then send `POST /api/v1/lease/{id}/release` with no body. The release tells Cogitator that the memory may be used again. This example takes the id from the grant in `$LEASE_ID`:

```bash
curl -X POST "http://127.0.0.1:8470/api/v1/lease/$LEASE_ID/release" \
  -H "Authorization: Bearer $COGITATOR_KEY"
```

## Listing leases

`GET /api/v1/lease` shows the held leases and the engines waiting to be loaded again.

## Using a lease from an AI agent

An AI agent connected to `cogitator mcp` can borrow memory before it runs GPU work such as image generation, training, or rendering. It calls `cogitator_lease_request` before the work and `cogitator_lease_release` after it, once its own program has freed the memory. The unloaded engines then load again.

```json
{
  "holder": "Product video render",
  "vram_mb": 12000,
  "reason": "Rendering a short clip",
  "ttl_secs": 1800,
  "wait_secs": 60
}
```

During a long job, the agent can call `cogitator_lease_list` between steps. If its lease is marked `wanted_back`, a game started or the owner paused Cogitator, and the agent should finish the current step and release the lease. `cogitator_lease_renew` extends a lease before it expires, shrinks it, or both. A lease cannot grow.

The lease tools need a manage key. Set it in `COGITATOR_KEY` or `COGITATOR_KEY_FILE` in the environment of `cogitator mcp`.

A lease taken without `pid` belongs to the MCP session and is released when the session ends. Set `outlive_session` to `true` to keep it longer. The time limit applies either way, so the lease also ends if the MCP server is killed outright.

Keep `wait_secs` near 60 unless the MCP client allows longer calls, because many clients cut off a tool call that runs long.

A refusal lists the programs holding the most video memory in `holders`. It may also list other machines with enough room in `elsewhere`.

## Running a program under a lease

`cogitator lease` takes a lease, runs a program, and releases the lease when the program exits. The program needs no code changes, and the command exits with the program's exit code.

```bash
cogitator lease --vram-mb 12000 --wait-secs 120 -- python render.py --frames 240
```

Put the program and its arguments after `--`. On Windows, a `.cmd` or `.bat` script needs its extension in the command.

The command reads a manage key from `COGITATOR_KEY` or `COGITATOR_KEY_FILE`, the same variables `cogitator mcp` uses. Set `COGITATOR_URL` to use a gateway on another machine. No config file is needed on the machine where the command runs.

When the gateway is on the same machine, the lease is tied to the command's process and ends even if the command is killed. Otherwise the command holds a 2-minute lease and renews it while the program runs.

The time limit defaults to the longest the host allows. A lease cannot outlast that maximum, 4 hours by default, even if the program is still running. After the lease ends, local models may load into the same memory.

If the owner wants the memory back, the command prints a warning and leaves the program running. Stop the program when convenient to release the lease.

## What gets unloaded

Cogitator unloads only as much as the request needs. Idle engines go before busy ones, and engines that hold video memory go before CPU-only ones. CPU-only engines are taken only when system memory is short. After that, engines go in this order:

1. Ordinary engines.
2. Warm engines.
3. Resident (always on) and elastic engines.
4. Pinned engines.

Inside each group, the less important engines (higher priority number) and those unused the longest go first. Unlike ordinary [eviction](eviction.md), a lease can unload resident and pinned engines. List an engine in `keep` if it has to stay loaded.

These are never taken:

- An engine serving an interactive request.
- An image or video job in progress on ComfyUI or sd.cpp, which runs to its end.
- An elastic engine with `stays_up = true`.
- An engine listed in `keep`.

An automated request in flight gets `preempt_drain_secs` (default 20) to finish and is then cut.

Jobs sent straight to ComfyUI count as busy work too. Cogitator reads ComfyUI's queue to find them, and treats a queue it cannot read as busy.

When unloading engines is not enough, the programs listed in `yield_urls` under `[gate]` are asked to give memory back.

## While a lease is held

The memory ledger sets the leased video memory aside and shows it as leased. An engine that fits beside the lease loads as usual. One that does not fit is refused as on any full machine, with a message naming the holder, and a role chain moves on to its next member. On Windows and Linux, a lease's video memory does not affect CPU-only engines. On a Mac, they share one memory pool with the GPU, so a lease can unload them, and one that does not fit beside the lease is refused.

The unloaded engines stay down until the lease ends, unless a request asks for one that fits beside the lease. An unloaded resident engine has no room reserved for it during that time.

If a game starts or the owner pauses Cogitator, the lease stays and is marked `wanted_back` with the reason. A holder with a long job should check `GET /api/v1/lease` between steps, and when it sees the mark, finish the current step and release.

Leases are saved in `leases.json` in the data directory and survive a restart. A lease that was still being freed at the restart is dropped, and its engines are loaded again.

## How engines are restored

Cogitator loads the unloaded engines again after a lease is released, expires, or ends with its process. It waits `restore_delay_secs` (30) first, then loads one engine at a time, at least 5 seconds apart. The engine with the lowest priority number goes first, since a lower number is more important. Among engines of equal priority, resident engines load before others, then warm engines, and any remaining ties follow the order in which the engines were unloaded. An engine loads only when it fits without unloading anything else.

Nothing is restored during a game, during an owner pause, or while another lease request waits. A normal request for a waiting engine still loads it if it fits.

An engine that fails to start is tried up to three times in total, then left to load on demand. Unloading an engine by hand removes it from the restore list, and so does any yield. The restore list is saved with the leases and survives a restart.

## Lease, yield, unload, or pause

Use a lease when a program needs memory to stay free while it works. The other calls suit one-time unloads and closing the gate to everyone.

| Call | What it does | What happens next |
| --- | --- | --- |
| `POST /api/v1/lease` | Frees the memory asked for and sets it aside. | The memory is held until release or the time limit, then the same engines come back. |
| `POST /api/v1/yield` | Unloads every idle engine except residents, once. | The next request for a model loads it again. The warm keeper leaves warm engines down for 15 minutes. |
| `POST /api/v1/unload` with `{"model": "<id>"}` | Unloads one idle engine. Residents are refused. | A warm engine stays down for 15 minutes. |
| `POST /api/v1/gate/pause` with `{"minutes": n}` | Closes the gate to every caller and unloads idle gated engines. | The gate stays closed for `n` minutes (default 60, 1 to 1440) or until `POST /api/v1/gate/resume` lifts the pause. |

A pause needs a `[gate]` table in the config file.

## Windows, Linux, and macOS

Requesting, holding, renewing, shrinking, and releasing a lease work the same on all three systems, and so does ending a lease when its `pid` exits. The systems differ in how memory is counted and in which programs Cogitator can name.

| System | Programs named in `holders` | Memory each engine and lease holder takes |
| --- | --- | --- |
| Windows | By video memory, from performance counters | Measured per process |
| Linux with an NVIDIA card | By video memory, from NVML | Measured per process |
| Linux with any other GPU | None | Estimated |
| macOS | By resident memory, from `ps` | Estimated |

Where the table says "Estimated", Cogitator counts each engine at the size in its config and judges a holder's use by how much other programs' memory grew. Linux with an NVIDIA card falls back to the same estimate, with an empty `holders` list, when Cogitator runs inside a container, because the driver names processes by ids the container cannot see.

On a Mac, video memory and system memory are one pool. A lease sets aside `vram_mb` and `ram_mb` added together, and refusal messages say "unified memory". CPU-only engines draw on the same pool, so a lease can unload them, and one that does not fit beside a lease is refused.

The commit memory floor (`[gate] commit_floor_mb`) applies on Windows only, because Linux and macOS do not report a commit limit that stops allocations.

## Configuration

The `[lease]` table in the config file is optional. These are the defaults:

```toml
[lease]
default_ttl_secs = 600
max_hold_secs = 14400
max_wait_secs = 600
restore_delay_secs = 30
```

`default_ttl_secs` is the time limit of a lease that does not set one, and `max_hold_secs` is the longest a lease can last, renewals included. `max_wait_secs` caps `wait_secs` in a request. `restore_delay_secs` is the pause between the end of a lease and the first engine loading again.

## The web console

The machine's page has a "Memory leases" panel that lists each lease with its holder, reason, memory asked, engines unloaded, and time left. The "End lease" button ends a lease from there. The panel also lists the engines waiting to load again, and it appears only when there is something to show. The memory ledger shows the leased amount.

## The Windows tray icon

The tray menu lists who holds each lease and how long is left, with an item to end it. For ten minutes after a lease, the menu also says which models have loaded again.

The dot on the icon turns amber when a holder is asked to give memory back. Lease information appears in the menu and the tooltip, and no pop-up notification is sent.
