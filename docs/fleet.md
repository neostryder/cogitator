# Fleet

A fleet is a set of Cogitators that know each other as peers. Each keeps its own config, ledger, and engines, and any of them can be down while the others carry on.

## Contents

- [Peers](#peers).
- [Roles and chains](#roles-and-chains).
- [Backups for a single model](#backups-for-a-single-model).
- [When a link fails](#when-a-link-fails).
- [Telling other tools what a model is for](#telling-other-tools-what-a-model-is-for).
- [Finding models that are not being used](#finding-models-that-are-not-being-used).
- [Reading an answer](#reading-an-answer).
- [Activity](#activity).
- [Job events](#job-events).

## Peers

A peer is another Cogitator that this one calls through its gateway with an `infer` key. Point `key_file` at the key so the secret stays out of the config. Use a `manage` key if the cabinet should also show the peer's ledger. Set `listen` on the peer to an address reachable on your private network and restrict access with a firewall.

A peer takes `url` for a single address, and it may instead (or also) take `urls`, a list of more addresses for the same machine, such as one for each network link. When both are set, `url` comes first, and the addresses are tried in that order. At each poll, which runs every 5 seconds, the first address that answers becomes the one in use, so the preferred address is back in use as soon as it answers again. When a request finds the address in use refusing or timing out connections, the request tries the other addresses before giving up. Any answer, even an error status, counts as final, so a request is never sent twice. If no address answers, the host list shows the failure for the first one. The host list (`GET /api/v1/hosts`) shows the address in use as `url` and all of the addresses as `urls`. A peer needs at least one address, and each address must start with `http://` or `https://`.

```toml
[[peers]]
name = "studio"
urls = ["http://192.0.2.60:8470", "http://198.51.100.28:8470"]
key_file = "keys/studio.key"
```

A peer that answers 401 or 403 is marked down, and so is one that cannot be reached. It stays out of the way until it answers again, and a peer whose gate is closed leaves the roster for as long as the gate holds. A request that another Cogitator already forwarded is served from local models only, so two machines never pass one request back and forth.

Services marked `passthrough = true` with `backups` fail over to peers in order when the local engine cannot load or its connection fails. Client errors are returned directly, peers marked down are skipped, and a forwarded request cannot forward again. Callers should use the gateway's `/v1/cogitator/app/<id>/<rest>` URL on any node instead of an engine's own port.

## Roles and chains

A role is a name and a chain in the config:

```toml
[[roles]]
name = "summarize"
chain = ["summarize@studio", "apple-foundation", "gemma-4-e2b-it-qat"]
degrade = "ok"
spread = false
```

The first member that can serve the request wins. A local member loads through the ledger, evicting if it has to, and a `model@peer` member is forwarded to the peer, which answers using its own name for the model. With `degrade = "ok"` a later member may answer, and the response carries `x-cogitator-degraded: true`. With `degrade = "refuse"` only the first model may answer, on any host that has it, and the request fails otherwise.

A role entry can carry `body_defaults`, a set of request fields the gateway fills in when a request names that role and leaves them out. A field the caller sends is kept. Role defaults are applied before the engine's own `body_defaults`. `cogitator init` adds the default below to a role named `describe`, because a model left thinking can spend its whole token budget before writing any of the description.

```toml
[[roles]]
name = "describe"
chain = ["describe@studio", "gemma-4-e4b-it-qat"]
body_defaults = { chat_template_kwargs = { enable_thinking = false } }
```

When a non-streamed `/v1/chat/completions` request names a role, a successful answer with no text, tool call, function call, refusal, or audio counts as a failure, and the gateway tries the next member in the chain. An answer that carries log probabilities is not judged. If no member returns text, the gateway answers 502 with error code `empty_reply`. Streamed answers and requests that name a model directly pass through unchanged.

### Embedding spread

An embedding role can distribute requests across nodes:

```toml
[[roles]]
name = "embed-gemma2"
chain = ["embeddinggemma-2", "embeddinggemma-2@bravo", "embeddinggemma-2@studio"]
spread = true
spread_timeout_secs = 120
trust_unhashed = false
```

For `POST /v1/embeddings`, `spread = true` selects an unsplit request's member by the fewest requests in flight, then by the lowest recent full-response latency. The gateway keeps an exponentially weighted moving average per engine and node, with weight 0.3 for each new measurement. An unmeasured member starts at half the lowest measured latency, so it gets a turn soon; ties keep chain order. Other endpoints keep the existing choice by requests in flight. Roles default to `spread = false`. With `degrade = "refuse"`, embedding spread restricts the request to chain position 1, including when it falls back to the proxy chain.

The gateway rebuilds local capabilities for each request and reads peer capabilities from the five-second fleet poll. Each request binds its role fingerprint to these documents and the peer poll generations, so a changed model can establish a new fingerprint without a restart. The first comparable member in chain order establishes the vector space. Members must report the same weights hash, revision, source, dimension, and query and document prefixes; their model aliases can differ. A member with a different fingerprint is excluded from both single and bulk spread, with one warning per role and member. A peer role is eligible only when all its local chain members report the same fingerprint. The fingerprint describes catalog metadata, not the engine's runtime embedding settings, so the gateway also checks every returned vector's length.

A member without a catalog weights hash is excluded by default. The role option `trust_unhashed = true` lets matching metadata with unknown hashes compare; its default is false. If no member is fingerprintable or no healthy member is eligible, the request falls back to the existing proxy chain and logs the reason once per role. The same fallback covers pending startup capabilities and the first five seconds after a failed capabilities fetch. A failed fetch keeps the peer's last good capabilities document.

An input array of eight or more strings is split when at least two matching members are healthy. With 32 or fewer inputs per healthy matching member, the array is cut into one contiguous chunk per selected member, and each of them gets at least one input. Chunks are sized by inverse seconds per input rather than full-response latency, measured with the same moving average, and fractional remainders go in chain order on ties. With more than 32 inputs per healthy matching member, the array is cut into batches of 32, and each member takes the next batch as soon as it finishes one. A member slower than expected then holds back one batch instead of a large share, and a member that fails or is skipped stops taking batches. For each chunk or batch, the gateway copies a request template without its input and inserts only that slice. These requests run concurrently across members, keep the caller's key class, and enter each node's normal admission and gate checks. Forwarding sends the caller's class explicitly, so a peer key can only lower it. Each attempt has a total timeout, including its response body, set by the role's `spread_timeout_secs` (default 120 seconds, valid range 1 through 3600). A request that another node forwarded uses local members only.

Only connection errors, timeouts, non-elastic server errors, and malformed answers put a member in a 30-second cooldown. A success clears a failure only when its request started after that failure was recorded. A failed chunk retries once on another healthy matching member. Client errors, including 429, retain their upstream status, body, content type, and retry headers and do not retry or cool a member. An elastic engine's 503 can try another member without cooldown; peer capabilities identify elastic engines with `elastic = true`. A peer's 401 or 403 skips that member for this request and logs a configuration warning once per role without cooling the fleet. If retries exhaust an upstream error, the upstream status and body reach the client.

Requests that do not split relay the upstream body bytes, status, content type, and `x-cogitator-error`, `x-cogitator-retry`, and `retry-after` headers unchanged. A flat token-id array counts as one input and does not split. Empty input arrays and nested arrays return a local `400 bad_request` with an OpenAI error object. Only arrays of strings can split; other inputs go through the unsplit path for engine validation.

A split answer keeps the normal embedding JSON shape: `object`, `model`, `data`, and `usage`. Its `model` field is the requested role name. The gateway restores input order, rewrites `data[].index` from zero, and sums integer usage counters. Missing usage defaults to `{}`; non-integer counters are skipped, and integer overflow saturates at the JSON integer bounds rather than failing a valid request. Vector arrays and base64 strings both work. Missing or duplicate rows, a missing or unexpected served model, or a changed advertised fingerprint fail the member's attempt. Member-attributable failures that exhaust retries return `503 embedding_chunk_failed` with `Retry-After: 30`; internal reassembly failures return 502. Every merged vector must match the length of chunk 0's first vector; a mismatch returns `502 embedding_dimension_mismatch` and cools the member that disagreed. The gateway returns no partial vectors.

The `x-cogitator-host` header lists the nodes that supplied successful chunks, separated by commas, for example `alpha,bravo`. The `x-cogitator-model` and `x-cogitator-chain-position` headers likewise list distinct engine names and positions, for example `embeddinggemma-2` and `1/3,2/3`. The activity record keeps the host list and the first listed chain position, and records retries and local model wakes. Matching fingerprints let a later member answer without marking an embedding spread answer degraded.

## Backups for a single model

```toml
[[engines]]
id = "gemma-4-12b"
backups = ["gemma-4-12b@bravo", "gemma-4-e4b-it-qat@studio"]
```

The engine key `backups` (default empty) lists `model@peer` members that serve a request naming this engine directly when the engine cannot. Each entry uses the peer's own name for the model, which can be a different, smaller model. The request tries the engine on this node, then each backup in order, and the first member that can serve wins. Fall-through happens on the same events as in a role chain: a closed gate, a full ledger, a draining or shed engine, a crash or 5xx while a later member remains, a stepped-aside elastic engine, or a down peer.

The response carries the usual `x-cogitator-host`, `x-cogitator-model`, and `x-cogitator-chain-position` (for example `2/2`). A backup whose model name differs from the one requested adds `x-cogitator-degraded: true`. A backup running the same model name on another peer is not marked degraded.

Backups apply only to direct requests. When the engine is a member of a role, the role's chain stays as written and the engine's backups are not added to it. A request for `model@peer` stays on that peer. A request that another Cogitator already forwarded is served from local models only, so two nodes that list each other as backups cannot loop.

Config load, and so `cogitator check`, rejects an entry unless it is `model@peer` with exactly one peer, the peer is defined in `[[peers]]`, and the peer is not this node. A list longer than two entries loads, and `cogitator check` prints a warning for it. One config cannot show a cycle across nodes, so the forwarded-request rule is what stops one. `GET /api/v1/catalog` lists each engine's `backups`.

`cogitator backups suggest` proposes backups for engines that have none. A peer `manage` key lets the command read the catalog and ledger, compare models by kind and shared use, and exclude models whose memory cost exceeds the peer's total budget. If the peer denies access to the catalog, the command tries the capabilities and model-list endpoints. With this reduced detail, it suggests only the same model. If the budget is unavailable, each proposed entry is labeled "capacity unchecked". `--max N` limits proposals to zero, one, or two per engine. `--write` saves a `.pre-suggest` copy of the config, inserts the proposals, and validates the result.

## When a link fails

The chain moves on when a member cannot load (no capacity, a failed start, a closed gate, or a deferral of low-class work), when an interactive load preempts it, when its peer is down or answers 401, 403, 404, 502, 503, or 504, when an elastic engine has stepped aside, and when a local engine crashes or answers with a 5xx while a later member remains. If the last member answers 5xx, that answer goes to the client unchanged. If the chain runs out, the client gets `503 chain_exhausted`, and the message lists every member tried and why it was passed over.

An engine can also name request fields it cannot serve:

```toml
[[engines]]
id = "apple-foundation"
rejects = ["response_format"]
```

A request carrying one of those fields skips that engine and goes to the next member, and when no member can serve it the answer is `503 unsupported_request`. Use `rejects` for a model that cannot take a field, such as JSON-schema output.

## Telling other tools what a model is for

An engine can declare what it is for, so a tool that routes work can choose it without guessing:

```toml
[[engines]]
id = "gemma-4-e4b-it-qat"
uses = ["summarize", "extract", "classify"]
strengths = "Fast on short documents."
limits = "Loses the thread past about 8000 tokens."
```

A use is a plain lowercase word such as `summarize`, `describe`, `embed`, `transcribe`, `classify`, `extract`, `chat`, or `code`, with at most 16 per engine. Each of `strengths` and `limits` is one line of at most 200 characters. An engine that declares no uses gets the default for its kind: embedding models are for `embed`, speech models for `transcribe`, vision models for `describe` and `chat`, and text models for `chat`.

A key with `manage` scope reads `GET /api/v1/catalog`. It returns this machine's engines, each with its kind, state, memory cost, context size, `uses`, `uses_declared`, `strengths`, and `limits`, followed by every role with its chain and whether it refuses degraded answers. A chain member written `model@peer` is described by that peer's own catalog.

## Finding models that are not being used

Every time a model takes a request, Cogitator notes the time in `models/last-served.json` in the data folder, so the record survives a restart. The cabinet's Engines table shows it under "Last served", and `GET /api/v1/ledger` returns the same moment as `last_served` (seconds since the Unix epoch).

To see what has gone quiet, call `GET /api/v1/retention` with a `manage` key. The default window is 30 days; `?days=` takes anything from 1 to 3650. The answer lists two kinds of file. One is a model an engine uses that has served nothing for the whole window. The other is a download more than three days old that no engine points at. A model that has never served a request is counted idle from the day tracking started or the day it was downloaded, whichever came later, which means a fresh install cannot be flagged before the window has had time to pass. Anything run by an always-on, warm, or shared-device engine is left out.

Each candidate names its engines and the roles they sit in. It also lists the other members of each role's chain and any engines of the same kind, and it ends with a `summary` sentence that says what the model is for and what already covers that job. That sentence is the question to put to the owner. The endpoint only reports, and a file is never removed because it appears there.

## Reading an answer

Every answer says who served it. `x-cogitator-host` and `x-cogitator-model` name the machine and model, `x-cogitator-chain-position` gives the member's place in the chain such as `2/3`, `x-cogitator-degraded` appears when a later member answered, and `x-cogitator-error` carries the gateway's own reason when it refused.

## Activity

The cabinet's Activity page and `/api/v1/activity` cover the last 5000 requests. For each one they show the key that sent it and its class, whether the request carries an orchestrator mark (`via_augur` is true when the key name or the source string contains `augur`, or when the request has `x-augur-route` or `x-augur-activity`), what it was for (an `x-cogitator-activity` header, or read from the path), the model asked for and the one that answered, and the chain position. They also show the members passed over and why, the engine's own error text, the request size, whether it streamed or asked for structured output, the time to first byte, and an outcome of ok, degraded, refused, or failed. Failures are grouped by cause, so a problem that repeats a thousand times reads as one row. A Models table (the `models` list in the JSON) groups the same requests by the model that answered, with each model's request count, its share of all answered requests in percent, the median answer time, the slowest 1 in 20 (95th percentile), the failures, and the last request. A request that woke the engine is timed apart in `wake_ms`, the median including the load, so one slow load does not skew the answer times, and a request that no model answered belongs to no row.

## Job events

Each node serves its own [job ledger](job-ledger.md) at `GET /api/v1/jobs?since=<cursor>`, which requires manage scope. The feed covers local requests, media jobs, model loads and evictions, installs, and downloads, and its node identity and event sequence survive a restart. A node never republishes its peers' events. Collectors poll every node directly, keep a separate cursor for each one, and treat HTTP 410 as an expired cursor.
