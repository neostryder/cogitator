# Job ledger

Cogitator records metadata for media jobs, model requests, model loads, model evictions, installs, and downloads. The gateway includes direct application calls and the internal model calls used by document reading, similarity scoring, and model-card reading. The feed contains this node's own operations. Forwarded requests retain the caller's stamp, and each receiving node records its own work.

## Endpoints

Both endpoints require a key with manage scope, or a signed-in identity that the existing gateway allows to manage the node. The capabilities document advertises them under `jobLedger`.

| Request | Response |
| --- | --- |
| `GET /api/v1/jobs?since=0` | A version 1 event page. Omitting `since` means `0`. |
| `GET /api/v1/jobs/{id}` | The current snapshot for a local id or this node's qualified id. An absent id returns HTTP 404. |

```json
{
  "version": 1,
  "node": "node-0123456789abcdef0123456789abcdef",
  "events": [],
  "next": "0",
  "more": false
}
```

Each event has `seq`, `at`, and `job`. `seq` is an unsigned 64-bit decimal string without leading zeros, except for `0`. The first event has sequence `1`. Event times use milliseconds since the Unix epoch. The sequence orders events even when the system clock changes.

A page contains the contiguous events after `since`, up to 1000 events and a 3 MiB event serialization budget. `next` equals the last emitted sequence, or exactly the requested cursor for an empty page. `more` says whether another page is ready. A cursor newer than this node's log returns HTTP 400 with `future_cursor`. Invalid decimal cursors return HTTP 400 with `invalid_cursor`.

A cursor older than the retained log returns HTTP 410. Its body is `{"error":{"code":"cursor_expired","message":"The job cursor is older than the retained log.","oldest":"<cursor>","retentionDays":7}}`. `oldest` is the earliest cursor from which a contiguous replay remains possible. The endpoint does not reset a collector's cursor. A collector must decide how to handle its missing history before using that cursor. Augur's current poller marks the node unreachable on this response; it has no automatic recovery path for an expired cursor.

## Snapshots

The Rust wire types are in [`jobs.rs`](../crates/cogitator/src/jobs.rs). Each event carries a full snapshot with these fields:

| Fields | Values |
| --- | --- |
| `id`, `node`, `localId` | The qualified id is `<node>:<localId>`. Each component uses 1 to 128 ASCII letters, digits, dots, underscores, or hyphens. |
| `kind` | `media-job`, `llm-request`, `model-load`, `model-evict`, `install`, or `download`. |
| `state` | `queued`, `running`, `stalled`, `done`, `failed`, or `canceled`. A collector owns the `node-lost` overlay. |
| `stamp`, `attribution` | Caller claims and a source for each attribution group. |
| `summary`, `summarySource` | One ASCII line of at most 120 characters. Its source is `caller`, `local-model`, or `none`. An absent summary is the empty string with source `none`. |
| `route`, `model`, `activity` | A nullable route, a nullable model, and an activity of at most 120 characters. |
| `createdAt`, `startedAt`, `endedAt`, `durationMs`, `updatedAt`, `lastActivityAt` | Millisecond times. Start, end, duration, and last activity can be null. A terminal duration is end minus start, or creation if the operation never started. |
| `activityLine` | An optional transient ASCII progress line, limited to 120 characters. The log never writes this field. |
| `parentId`, `retryOf`, `retriedAs` | Nullable qualified ids. Media retries receive new ids and link both attempts. Forwarding carries the originating request id in `X-Cogitator-Job-Parent`. |
| `usage` | Nullable provider-reported input tokens, output tokens, cached reads, reasoning tokens, and cost in USD. The source is `reported`; absent figures are not estimated. |
| `exitReason`, `compacted` | A nullable metadata exit code and a boolean. This implementation expires old snapshots instead of emitting compacted summary rows, so its snapshots set `compacted` to false. |

Requests remain running through response streaming. A client disconnect records cancellation. An upstream stream failure records failure while preserving the gateway's existing clean stream termination. Download byte counts, model readiness, and media resource waits supply progress. Generated answer fragments never supply ledger progress.

## Attribution and summaries

The gateway decodes the eight stamp headers once per authenticated route call. Header names ignore case, and values use UTF-8 percent encoding. The fields are `sessionId` (`X-Augur-Session`), `sessionTitle` (`X-Augur-Session-Title`), `origin` (`X-Augur-Origin`), `originLabel` (`X-Augur-Origin-Label`), `pid` (`X-Augur-Pid`), `parentPid` (`X-Augur-Parent-Pid`), `host` (`X-Augur-Host`), and `summary` (`X-Augur-Summary`). Process ids must be positive safe integers. Other text fields allow at most 256 UTF-16 units without control characters. A summary replaces non-ASCII characters with spaces, collapses whitespace, keeps at most 120 characters, and trims the result.

The `session`, `origin`, `process`, and `host` attribution groups each use `stamped`, `inferred`, or `unknown`. A partial claim stamps its group. A malformed value or repeated stamp header discards the whole stamp and leaves all groups unknown. The request still runs.

For unstamped groups, the gateway infers origin from the user agent and host from the socket peer address. It ignores forwarding-address headers. Windows checks the TCP owner table for a loopback caller's process. Linux checks the socket inode and readable process descriptors with a 50 ms search budget. Other platforms leave process attribution unknown. The heuristic never invents a session title. In-process maintenance uses inferred service and process metadata. New model-card queue entries retain their caller context across restarts. Legacy queue entries without context use inferred service attribution. The local read enters the ledger when its request starts.

Missing summaries run asynchronously through the local `summarize` role with a 750 ms deadline. Only local role members are considered. Eviction summaries use another model that is already loaded, so recording an unload does not cold-load a replacement. The summary input contains operation metadata, such as kind, route, model, and activity. It does not contain the task's prompt or answer, so the resulting description explains the operation rather than its task-specific intent. A successful reply adds a later event. A timeout, unavailable role, or failed call leaves source `none`. Summary calls carry a fixed caller summary and a forwarding guard, and their internal context suppresses further summary work. Offline installer calls without an attached gateway manager leave source `none`.

## Storage and retention

The data folder contains `jobs/events.jsonl` and a writer lock. The first JSON line checkpoints the node identity, retained cursor floor, and snapshots at that floor. Later lines append complete events. Each append synchronizes the file before publishing its sequence in memory. A new installation creates a random node identity. Retaining the data folder retains that identity and the local id sequence. Losing the log creates a new identity instead of reusing old qualified ids.

Only one process writes a data folder at a time. A CLI installer refuses work if another process owns the log; a running node accepts catalog installation through its gateway install queue. An invalid log causes an error instead of starting a replacement log. Recovery removes an incomplete final line. It refuses corruption in a complete line. Active operations become failed with `host_stopped` at recovery, while pending install approvals remain queued. The media queue resumes interrupted work with a new ledger id.

The log retains every event for at least seven days, whether a collector has seen it or not. Compaction runs on feed reads and new operations, at most daily while the file is below half its limit. Above that size, each check can compact. It drops only an expired prefix, keeps the sequence floor, and writes the replacement checkpoint and remaining events before replacing the log. Active snapshots remain available. Terminal snapshots expire after 30 days during compaction. A quiet node can expire terminal checkpoints without receiving another event.

The main log is capped at 256 MiB and 50,000 retained snapshots. Compaction can temporarily require another 256 MiB. Each active job reserves 8192 bytes for its terminal event. If recent history fills the remaining space, new records fail instead of evicting events inside the seven-day window. Cleanup operations still release resources if logging fails and record a diagnostic. File synchronization errors make the feed unavailable until recovery.

The ledger stores no prompt, request body, answer, key, raw engine error, or download URL. It persists only the declared snapshot schema. Caller summaries and titles are accepted metadata, and their meaning is not inspected. Provider usage parsing has a 4 MiB in-memory record limit. The existing media queue and its result files retain their separate storage behavior. Retention is logical deletion and does not promise secure erasure of filesystem history.
