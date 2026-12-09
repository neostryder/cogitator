# Job ledger

The job ledger records metadata on each node for media jobs, model requests, model loads and evictions, installs, and downloads.

## Contents

- [Endpoints](#endpoints).
- [Snapshots](#snapshots).
- [Attribution and summaries](#attribution-and-summaries).
- [Storage and retention](#storage-and-retention).

Gateway requests count whether an application calls directly or Cogitator calls a model internally to read a document, score similarity, or read a model card. A node's feed holds only that node's own operations. A forwarded request keeps the caller's stamp, and the node that receives it records its own work.

## Endpoints

Both endpoints need a key with manage scope, or a signed-in identity that the gateway already allows to manage the node. The capabilities document lists them under `jobLedger`.

| Request | Response |
| --- | --- |
| `GET /api/v1/jobs?since=0` | A version 1 event page. A request without `since` reads from `0`. |
| `GET /api/v1/jobs/{id}` | The current snapshot for a local id or a qualified id on this node. An id that does not exist returns HTTP 404. |

```json
{
  "version": 1,
  "node": "node-0123456789abcdef0123456789abcdef",
  "events": [],
  "next": "0",
  "more": false
}
```

Each event has `seq`, `at`, and `job`. `seq` is an unsigned 64-bit decimal string with no leading zeros, apart from `0` itself, and the first event is sequence `1`. Event times are milliseconds since the Unix epoch. Sequence numbers keep events in order even when the system clock changes.

A page holds the contiguous events after `since`, up to 1000 events and a 3 MiB serialization budget for those events. `next` is the sequence of the last event on the page, or the requested cursor unchanged when the page is empty. `more` tells whether another page is ready. A cursor beyond the end of this node's log returns HTTP 400 with `future_cursor`, and a cursor that is not a valid decimal returns HTTP 400 with `invalid_cursor`.

A cursor older than the retained log returns HTTP 410 with this body: `{"error":{"code":"cursor_expired","message":"The job cursor is older than the retained log.","oldest":"<cursor>","retentionDays":7}}`. `oldest` is the earliest cursor from which the node can still replay events without a gap. The endpoint never resets a cursor for the collector, so a collector must advance to `oldest` itself, and events before `oldest` are gone. A collector that wants to keep going records that gap and resumes from `oldest`.

## Snapshots

Every event carries a full snapshot of its job. The Rust wire types are in [`jobs.rs`](../crates/cogitator/src/jobs.rs).

| Fields | Values |
| --- | --- |
| `id`, `node`, `localId` | The qualified id is `<node>:<localId>`. Each part is 1 to 128 ASCII letters, digits, dots, underscores, or hyphens. |
| `kind` | `media-job`, `llm-request`, `model-load`, `model-evict`, `install`, or `download`. |
| `state` | `queued`, `running`, `stalled`, `done`, `failed`, or `canceled`. Collectors apply the `node-lost` overlay themselves. |
| `stamp`, `attribution` | The caller's claims, plus the source of each attribution group. |
| `summary`, `summarySource` | A single ASCII line of up to 120 characters, with source `caller`, `local-model`, or `none`. A job without a summary has the empty string and source `none`. |
| `route`, `model`, `activity` | Route and model can be null. Activity holds up to 120 characters. |
| `createdAt`, `startedAt`, `endedAt`, `durationMs`, `updatedAt`, `lastActivityAt` | Times in milliseconds. Start, end, duration, and last activity can be null. When a job reaches a terminal state, its duration runs from start to end, or from creation to end if the operation never started. |
| `activityLine` | An optional, transient ASCII progress line of up to 120 characters. The log never stores it. |
| `parentId`, `retryOf`, `retriedAs` | Qualified ids, each of which can be null. A media retry gets a new id, and the two attempts link to each other. A forwarded request carries the originating request id in `X-Cogitator-Job-Parent`. |
| `usage` | Provider-reported input tokens, output tokens, cached reads, reasoning tokens, and cost in USD, or null. The source is `reported`, and Cogitator does not estimate figures the provider left out. |
| `exitReason`, `compacted` | A metadata exit code that can be null, and a boolean. This implementation expires old snapshots instead of writing compacted summary rows, so `compacted` is always false. |

A request stays running while its response streams. If the client disconnects, the job is recorded as canceled. An upstream stream failure is recorded as a failure, and the gateway still ends the client's stream cleanly as it did before. Progress comes from download byte counts, model readiness, and media resource waits, and never from generated answer fragments.

## Attribution and summaries

The gateway decodes eight stamp headers once for each authenticated route call. Header names are case-insensitive, and values are UTF-8 percent-encoded. The headers fill these fields: `sessionId` (`X-Augur-Session`), `sessionTitle` (`X-Augur-Session-Title`), `origin` (`X-Augur-Origin`), `originLabel` (`X-Augur-Origin-Label`), `pid` (`X-Augur-Pid`), `parentPid` (`X-Augur-Parent-Pid`), `host` (`X-Augur-Host`), and `summary` (`X-Augur-Summary`). Process ids must be positive safe integers. Other text fields hold up to 256 UTF-16 units and no control characters. For the summary, the gateway replaces non-ASCII characters with spaces, collapses whitespace, keeps at most 120 characters, and trims what remains.

Each attribution group, `session`, `origin`, `process`, and `host`, has the source `stamped`, `inferred`, or `unknown`. A claim that fills only part of a group still marks that group stamped. A malformed value or a repeated stamp header discards the whole stamp and leaves every group unknown, though the request still runs.

For groups without a stamp, the gateway infers origin from the user agent and host from the socket's peer address, and it ignores forwarding-address headers. On Windows, the gateway looks up a loopback caller's process in the TCP owner table. On Linux, it searches the socket inode and readable process descriptors within a 50 ms budget. Other platforms leave process attribution unknown. Inference never fills in a session title. Maintenance work inside the Cogitator process carries inferred service and process metadata. New model-card queue entries keep their caller context across restarts, while legacy entries without context get inferred service attribution. The local read enters the ledger when its request starts.

When a job has no summary, the gateway asks the local `summarize` role for one in the background, with a 750 ms deadline. Only local members of that role are considered. An eviction gets its summary from a different model that is already loaded, so recording an unload does not cold-load a replacement. The summary model sees operation metadata such as kind, route, model, and activity. It never sees the task's prompt or answer, so the result describes the operation and leaves out what the task was for. A successful reply adds a later event. On a timeout, an unavailable role, or a failed call, the source stays `none`. Summary calls carry a fixed caller summary and a forwarding guard, and their internal context stops them from starting more summary work. Offline installer calls with no attached gateway manager also leave the source `none`.

## Storage and retention

The ledger lives in `jobs/events.jsonl` in the data folder, alongside a writer lock. The first JSON line is a checkpoint with the node identity, the retained cursor floor, and the snapshots as of that floor. Every later line is one complete event. Each append synchronizes the file before its sequence is published in memory. A new installation gets a random node identity, and keeping the data folder keeps that identity and the local id sequence. If the log is lost, the node starts with a new identity and does not reuse old qualified ids.

Only one process writes to a data folder at a time. A CLI installer refuses to work while another process owns the log, but a running node accepts catalog installs through its gateway install queue. An invalid log produces an error, and Cogitator does not start a replacement log in its place. Recovery removes an incomplete final line and refuses to continue past a corrupt complete line. Operations that were active become failed with `host_stopped`, and pending install approvals stay queued. The media queue resumes interrupted work under a new ledger id.

The log keeps every event for at least seven days, whether or not a collector has read it. Compaction runs when the feed is read or a new operation is recorded. While the file is under half its size limit, compaction runs at most once a day, and above that size every check can compact. Each pass drops only the expired prefix, keeps the sequence floor, and writes the new checkpoint and the remaining events before it replaces the log. Active snapshots stay available, and terminal snapshots expire after 30 days when compaction runs. A quiet node can expire terminal checkpoints without receiving another event.

The main log is capped at 256 MiB and 50,000 retained snapshots, and compaction can temporarily need another 256 MiB. Each active job reserves 8192 bytes for its terminal event. If recent history fills the remaining space, new records fail, and no event inside the seven-day window is evicted to make room. Cleanup operations still release resources when logging fails, and they record a diagnostic. A file synchronization error makes the feed unavailable until recovery.

The ledger stores no prompts, request bodies, answers, keys, raw engine errors, or download URLs, and it persists only the declared snapshot schema. Caller summaries and titles are stored as metadata, and Cogitator does not inspect what they say. Provider usage parsing holds at most 4 MiB per record in memory. The media queue and its result files keep their own separate storage behavior. Retention deletes events logically and does not promise secure erasure from filesystem history.
