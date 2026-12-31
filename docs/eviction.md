# Eviction

When a model has to load and the ledger has no room, Cogitator unloads something else. This page covers what it picks, who is allowed to make it do that, and when a load is turned away instead.

## Contents

- [Essential services](#essential-services).
- [Preemption](#preemption).
- [Idle unload](#idle-unload).
- [The gate](#the-gate).
- [Pressure from other programs](#pressure-from-other-programs).
- [Warm engines](#warm-engines).
- [Memory leases](leases.md).

Only idle engines are candidates. A busy engine stays loaded, with one exception: an interactive request can cut automated work that is mid-request (see Preemption). Resident engines and engines that are already draining are never touched, and elastic engines free nothing because they count zero on the ledger.

Among the idle ones, engines that are not warm go first. Inside each group the less important engine goes first, which means the higher priority number, and a tie goes to whichever was used longest ago. Cogitator stops unloading the moment the new model fits.

Who may evict depends on the caller class. A low-class caller never evicts, so when its model does not fit, the request is deferred and the chain tries the next member. A normal caller can unload idle engines but never a busy one. An interactive caller can unload idle engines and then displace busy automated ones.

## Essential services

Residents are the node's essential services. A node with essential services should mark each one with `resident = true`. The ledger reserves each resident's memory while it is starting, down, or restarting, so other engines cannot take that memory at any caller class. A resident's admission excludes its own reservation, and a loaded resident takes its place on the ledger without being counted twice.

At startup and after registration changes the engine set, Cogitator logs an error naming the residents and their memory costs when they and the floor exceed total memory or the configured budget. It warns which warm engines cannot fit beside the residents and must wait. The ledger API includes `residents_mb`, `reserved_mb`, and `warm_unfit`; an unloaded warm engine's status also includes `waiting_reason` while the keeper waits. The keeper logs a changed wait reason once, including a needed eviction, a closed gate, or preemption, and clears the reason when the engine loads.

The resident watchdog can restart an `elastic` engine whose `status_path` keeps reporting busy. Set `stuck_busy_secs` on the engine to choose the wait, in seconds. The default is 180, and 0 disables the restart. The watchdog waits for a continuous busy spell free of games, owner pauses, and active pressure shedding. It restarts only with no requests in flight and at most once per engine every 15 minutes. The ledger reports `self_heals` since Cogitator started and adds `self_healed_at` in Unix seconds after the first restart. The watchdog logs each restart and reports load refusals on the first refusal, when the reason changes, and every 10 minutes while the same reason persists.

## Preemption

An interactive load that needs memory held by automated work gives that work `preempt_drain_secs` to finish. The default is 20 seconds, and 0 cuts at once. A request that is still running afterward is answered with `503 preempted` and an `x-cogitator-retry: elsewhere` header, so the client or the rest of the chain can retry on another machine. The evicted model reloads when someone asks for it again, or when the warm keeper brings it back.

## Idle unload

Each engine has an `idle_ttl_secs`, and it unloads when that long passes without a request. The reference config gives text and vision models 60 seconds, embeddings 600, and speech 300.

## The gate

A gated engine on a desktop loads only when the machine can spare it. A load is refused while a game is running (an executable listed in `[gate].games`, or any Steam launch). A game keeps the gate shut for `game_holdoff_secs` after Cogitator last saw it, 120 by default with 0 turning the hold-off off, so a launcher that shows its game process, loses it between launch steps, and shows it again does not let a warm engine reload into video memory the game is still allocating; once the hold-off has passed with no game seen, the gate opens and the warm keeper loads the engine again on its next 5-second pass. A load is also refused while an owner pause holds (set for a chosen time from the tray or the API), and for background callers until the keyboard and mouse have been idle for `idle_secs`, which is 300 in the reference config. It is also refused when the load would leave less than `vram_headroom_mb` of VRAM free. Left at 0, which is the default, the headroom is one sixteenth of the card's total memory, so every machine keeps the same share (1019 MB on a 16 GB card, 640 MB on a 10 GB card); a value above 0 replaces that share. That check counts what the card really has free plus the idle Cogitator engines the ledger could release.

When a load is refused because too little video memory is free, the refusal message names the programs holding the most of it, for example "only 4210 MB of video memory is free and loading needs 8200 MB plus 1019 MB for the desktop (held by other programs: dwm.exe 2100 MB, chrome.exe 1600 MB, process 99 150 MB)". The list has at most four programs, largest first. Several processes of one program, such as a browser, are added up under one name, a program holding under 100 MB is left out, and a process whose name cannot be found is shown as "process <pid>". Cogitator itself and every process it started are left out, because the ledger can unload those engines, so the list covers everything else. The gate status (`GET /v1/cogitator/gate`) carries the same list as `vram_holders`, an array of `{name, mb}`, and omits the field when the list is empty. The list is read on demand, only to explain a refusal, and is reused for 5 seconds. On Windows, the figures come from the "Local Usage" counter in the system's "GPU Process Memory" performance counter set, because Windows does not report per-process video memory through NVML and the "Dedicated Usage" counter can report impossible figures, such as hundreds of gigabytes for one program. On Linux with an NVIDIA card, they come from NVML's compute and graphics process lists. On macOS, where the GPU and the processor share one memory, the list goes by each program's resident memory, read from `ps`. The list is empty on Linux with any other GPU and when Cogitator runs inside a Linux container.

When a program outside Cogitator holds video memory and can give it back, list that program's yield URL in `yield_urls` in the `[gate]` table, for example `yield_urls = ["http://127.0.0.1:8090/yield"]`. The list is empty by default. When a load would be refused only because too little video memory is free, Cogitator sends an empty POST to each listed URL, and each server is expected to unload its models at once and load them again on its next request. Cogitator then checks the gate every half second for about five seconds and loads if the memory came back. If the memory stays in use, the load is refused as before. Each URL is asked at most once every 15 seconds. If a server is down, times out after 3 seconds, or answers with an error, Cogitator skips it and the refusal stands. Background callers never trigger the POST because they evict nothing.

On Windows, a machine with a `[gate]` table refuses to load an engine when the system can commit less than `commit_floor_mb` of memory. Windows fails allocations at the commit limit even when physical memory is free. The key goes in `[gate]` and defaults to 2048; set it to 0 to turn the check off. The check applies with or without a [memory lease](leases.md), and it does nothing on other platforms, which do not report commit.

A refused request moves to the next chain member. While a game runs or a pause holds, a watcher also unloads idle gated engines, and with `notify` on it shows a notice if the person comes back while one is still loaded. A machine set up with `cogitator init --gated` gates every engine, so a game empties its GPU and the machine leaves the fleet roster until the game exits.

The `[gate].notify` setting enables notices when a person returns or video memory pressure changes. Windows shows them on the desktop and logs the title if a notice cannot be shown. Other platforms write the notice to `logs/cogitator.log` in the data directory. If a configured notification relay accepts the notice, it handles delivery. A nonempty `COGITATOR_NO_NOTIFY` disables gate notices.

An install request (`POST /v1/cogitator/installs`) for a catalog model whose memory (`memory_mb` in the catalog) exceeds this machine's ledger budget is refused at once with HTTP 422 and the code `does_not_fit`. The error names the memory the model needs and the budget, and nothing is queued or downloaded. A model that reserves no memory, such as a CPU embedder, always passes this check. Under each engine's memory figure, the cabinet's Engines table shows that engine's share of the budget, or "over the budget" for an engine that can never load on this machine.

A game, an owner pause, or free memory under the headroom still unloads idle gated engines at once, without waiting for `pressure_hold_secs`.

## Pressure from other programs

Cogitator sheds engines when other programs on the machine take video memory. External memory is the device total minus device free minus what Cogitator itself holds. Where the platform gives per-process counters, Cogitator's own figure is measured over its process tree, including elastic engines that count zero on the ledger. Elsewhere it is the ledger sum of loaded engines. The budget is total minus external minus headroom, with headroom from the `vram_headroom_mb` rule (one sixteenth of the card when 0). Pressure holds when the ledger MB of loaded engines exceed the budget, or when a gate condition holds (a game, an owner pause, free memory under the headroom). A machine whose sensors cannot read video memory never reports pressure from the budget rule.

Pressure must hold for `pressure_hold_secs` (default 10) before anything is shed, so a short spike does nothing. Shedding covers every engine that costs memory, resident, warm, and gated alike, in the usual eviction order (engines that are not warm first, then the less important, then the longest idle), and it stops as soon as loaded memory is back under the budget. It never takes an engine with `pinned = true` (engine key, default false), a CPU-only engine (args with `-ngl 0`, `--gpu-layers 0`, `--n-gpu-layers 0`, or `--device cpu`), an engine with a zero ledger cost, or an engine measured at zero GPU memory.

An idle victim unloads at once. A busy victim is marked draining: new requests go to the next chain member or a peer, requests already running finish, and the engine unloads when none are left. With `pressure_drain_secs` above 0, a request still running after that many seconds is cut with the 503 preempted answer and the header `x-cogitator-retry: elsewhere`. The default of 0 waits without limit. While pressure holds, a load that would put loaded memory over the budget is refused with a message naming the programs holding the memory (the same list as a normal video-memory refusal), so the request moves to the next chain member. Once shedding has begun, the warm keeper, always-on engines, and gated loads bring nothing back until pressure has been clear for `pressure_clear_secs` (default 30).

When shedding starts, Cogitator sends the empty POST to every URL in `[gate].yield_urls` without waiting for a load to be refused. The safeguards are the same: a 3-second timeout, a down server skipped, and no ask on behalf of a background caller. The limit is one ask per URL every 15 seconds. Setting `[gate].pressure_shed = false` turns pressure shedding off and leaves the rest of the gate as it was. `GET /v1/cogitator/gate` (also `/api/v1/gate`) returns a `pressure` object with `active`, `over_budget`, `shedding_enabled`, `external_mb`, `budget_mb`, `loaded_mb`, `shedding` (engine ids), `draining` (engine ids), and `since_secs`, and leaves out any field whose value is unknown. `over_budget` reports whether loaded memory exceeds the current budget even when shedding is off or its hold interval has not elapsed; it is false when sensors cannot read the budget. `shedding_enabled` reports the `pressure_shed` setting, while `active` tracks shedding after the hold interval. The cabinet shows "Over budget, shedding off" when loaded memory exceeds the budget and shedding is disabled. Each shed decision is logged once at info level with the reason, the external, budget, and loaded figures, and the engine ids, and one more line logs when pressure clears. Request content is never logged.

## Keeping a guest running through a game

By default a game or a pause stops every elastic GPU engine, and the watchdog starts it again once nothing holds the gate. An engine whose port other tools depend on can set `stays_up = true` to be left running instead. Its own load gate then answers 503 while the GPU is taken and forwards requests to its failover servers, so callers on the same machine keep getting answers. Use it only for an engine that frees its video memory by itself when other programs need it.

## Making room for a guest

An elastic engine such as Laya counts for nothing on the ledger and steps aside by itself when other programs hold more than its limit of the video memory, so a model that stays loaded can shut it out. When a request reaches an elastic engine and it answers 503 because of video memory, Cogitator unloads every idle model on the machine that is not resident or pinned, warm ones included, then asks the engine's `status_path` once a second for up to 40 seconds until it says it is ready, and sends the request again. A caller of the low class never causes this, and neither does a guest that stepped aside for another reason, such as a game, because unloading models would not bring it back. The unloaded warm models stay down for 15 minutes, as after a manual unload, and the warm keeper then loads them again, by which time the guest has let go of its own memory. A guest that can hand the request to a server on another machine does that first and never reaches this step.

## Warm engines

A warm engine is the last to be unloaded and the first to come back. Any caller that is not background work can evict an idle warm engine, and the warm keeper loads it again as soon as memory is free. After a manual unload the keeper leaves that engine alone for 15 minutes.
