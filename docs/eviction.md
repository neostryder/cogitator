# Eviction

When a model has to load and the ledger has no room, Cogitator unloads something else. This page covers what it picks, who is allowed to make it do that, and when a load is turned away instead.

Only idle engines are candidates. A busy engine stays loaded, with one exception: an interactive request can cut automated work that is mid-request (see Preemption). Resident engines and engines that are already draining are never touched, and elastic engines free nothing because they count zero on the ledger.

Among the idle ones, engines that are not warm go first. Inside each group the less important engine goes first, which means the higher priority number, and a tie goes to whichever was used longest ago. Cogitator stops unloading the moment the new model fits.

Who may evict depends on the caller class. A low-class caller never evicts, so when its model does not fit, the request is deferred and the chain tries the next member. A normal caller can unload idle engines but never a busy one. An interactive caller can unload idle engines and then displace busy automated ones.

## Preemption

An interactive load that needs memory held by automated work gives that work `preempt_drain_secs` to finish. The default is 20 seconds, and 0 cuts at once. A request that is still running afterward is answered with `503 preempted` and an `x-cogitator-retry: elsewhere` header, so the client or the rest of the chain can retry on another machine. The evicted model reloads when someone asks for it again, or when the warm keeper brings it back.

## Idle unload

Each engine has an `idle_ttl_secs`, and it unloads when that long passes without a request. The reference config gives text and vision models 60 seconds, embeddings 600, and speech 300.

## The gate

A gated engine on a desktop loads only when the machine can spare it. A load is refused while a game is running (an executable listed in `[gate].games`, or any Steam launch). A game keeps the gate shut for `game_holdoff_secs` after Cogitator last saw it, 120 by default with 0 turning the hold-off off, so a launcher that shows its game process, loses it between launch steps, and shows it again does not let a warm engine reload into video memory the game is still allocating; once the hold-off has passed with no game seen, the gate opens and the warm keeper loads the engine again on its next 5-second pass. A load is also refused while an owner pause holds (set for a chosen time from the tray or the API), and for background callers until the keyboard and mouse have been idle for `idle_secs`, which is 300 in the reference config. It is also refused when the load would leave less than `vram_headroom_mb` of VRAM free. Left at 0, which is the default, the headroom is one sixteenth of the card's total memory, so every machine keeps the same share (1019 MB on a 16 GB card, 640 MB on a 10 GB card); a value above 0 replaces that share. That check counts what the card really has free plus the idle Cogitator engines the ledger could release.

When a load is refused because too little video memory is free, the refusal message names the programs holding the most of it, for example "only 4210 MB of video memory is free and loading needs 8200 MB plus 1019 MB for the desktop (held by other programs: dwm.exe 2100 MB, chrome.exe 1600 MB, process 99 150 MB)". The list has at most four programs, largest first. Several processes of one program, such as a browser, are added up under one name, a program holding under 100 MB is left out, and a process whose name cannot be found is shown as "process <pid>". Cogitator itself and every process it started are left out, because the ledger can unload those engines, so the list covers everything else. The gate status (`GET /v1/cogitator/gate`) carries the same list as `vram_holders`, an array of `{name, mb}`, and omits the field when the list is empty. The list is read on demand, only to explain a refusal, and is reused for 5 seconds. It is Windows only for now. Windows does not report per-process video memory through NVML, so Cogitator reads the system's "GPU Process Memory" performance counters, which give the dedicated usage of each process. On macOS and Linux the list is empty and the refusal message is unchanged.

To make a program outside Cogitator that holds video memory, such as a Laya server, give that memory back when a load needs it, list the program's yield URL in `yield_urls` in the `[gate]` table, for example `yield_urls = ["http://127.0.0.1:8010/yield"]`. The list is empty by default. When a load would be refused only because too little video memory is free, Cogitator sends an empty POST to each listed URL, and each server is expected to unload its models at once and load them again on its next request. Cogitator then checks the gate every half second for about five seconds and loads if the memory came back. If the memory stays in use, the load is refused as before. Each URL is asked at most once every 15 seconds. If a server is down, times out after 3 seconds, or answers with an error, Cogitator skips it and the refusal stands. Background callers never trigger the POST because they evict nothing.

A refused request moves to the next chain member. While a game runs or a pause holds, a watcher also unloads idle gated engines, and with `notify` on it shows a notice if the person comes back while one is still loaded. A machine set up with `cogitator init --gated` gates every engine, so a game empties its GPU and the machine leaves the fleet roster until the game exits.

An install request (`POST /v1/cogitator/installs`) for a catalog model whose memory (`memory_mb` in the catalog) exceeds this machine's ledger budget is refused at once with HTTP 422 and the code `does_not_fit`. The error names the memory the model needs and the budget, and nothing is queued or downloaded. A model that reserves no memory, such as a CPU embedder, always passes this check. Under each engine's memory figure, the cabinet's Engines table shows that engine's share of the budget, or "over the budget" for an engine that can never load on this machine.

## Warm engines

A warm engine is the last to be unloaded and the first to come back. Any caller that is not background work can evict an idle warm engine, and the warm keeper loads it again as soon as memory is free. After a manual unload the keeper leaves that engine alone for 15 minutes.
