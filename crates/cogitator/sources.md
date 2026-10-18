# Model source clients

`sources::SourceClient` looks up models on Hugging Face and Civitai and records what those APIs say about them. Every Hugging Face repository becomes one `Variant`, and so does every Civitai model version. Call `variants(base)` to get the route envelope, or `merge(base)` for just the deduplicated `Vec<Variant>`. That list is sorted by downloads, most first, with id breaking ties and variants that have no popularity data at the end. The profile and sample consumers call `huggingface_model`, `huggingface_relations`, `civitai_model`, `civitai_search`, and `model_card` directly, which is why those functions are public.

## Routes and JSON

Callers need the Infer scope, the same one media jobs use. A host with no media engine can still look up sources with the default settings.

- `GET /api/v1/media/variants?base=<repo-or-name>` returns `{base, variants, fetched_at, sources: {huggingface, civitai}}`. Passing `civitai:<modelId>`, or just a numeric Civitai model id, makes the client fetch that Civitai model first and then search Hugging Face for the base name of its first version. Hugging Face status is `ok` or `error`. Civitai can also report `no-token`, meaning the lookup worked anonymously and its variants are in the response. A failed anonymous lookup is plain `error`. One source failing leaves the other source's results untouched. When a repository detail request fails, the relation-list data already fetched is kept and Hugging Face is marked `error`.
- `GET /api/v1/media/model-card?id=hf:<owner/repo>` or `?id=civitai:<modelId>:<versionId>` returns `{variant, text, card_status, card_data, revision, trained_words, images, fetched_at}`. On Hugging Face, `text` is the README as published. Civitai has no README, so `text` there is the model description and the version description joined by two newlines, still in the source's HTML. `card_status` is `ok`, `missing`, `gated`, or `error`. If the card text cannot be fetched, `text` is null while the stated model fields come back as usual. `card_data` holds the source's `cardData` for Hugging Face. For Civitai it holds `model` and `version`, and their stated usage permissions come with them. Images arrive as `{url, nsfwLevel, type, meta}`, where `type` says image or video and `meta` carries the source's prompt metadata. Sample media is never downloaded.

A `Variant` has these fields and no others:

```json
{
  "id": "hf:owner/repo",
  "source": "huggingface",
  "url": "https://huggingface.co/owner/repo",
  "name": "repo",
  "maker": "owner",
  "base": "owner/base",
  "relation": "quantized",
  "kind": "checkpoint",
  "formats": ["gguf"],
  "quant_tiers": [{"name": "Q4_K_M", "size_bytes": 300}],
  "downloads": 120,
  "likes": 3,
  "created_at": null,
  "updated_at": null,
  "license": null,
  "gated": null,
  "nsfw": null,
  "pipeline_tag": null,
  "tags": [],
  "files": [{"name": "model-Q4_K_M.gguf", "size_bytes": 300}],
  "requires": [],
  "family": null
}
```

`source` is `huggingface` or `civitai`. `relation` is `official`, `quantized`, `finetune`, `adapter`, or `merge`. `kind` is `checkpoint`, `lora`, `text-encoder`, `vae`, or `other`. Identity, classification, and collection fields are always present. The rest (maker, base, popularity, dates, license, gating, NSFW state, pipeline tag, sizes, and family) are null whenever the source leaves them out. If a Civitai version has no stats, the model totals do not fill in for it. Since Civitai does not report Hugging Face gating, `gated` stays null on every Civitai variant.

Classification is heuristic. The client reads tags, library names, and file names to decide relation, kind, formats, and platform hints. An FP8 conversion tagged as a finetune counts as `quantized`. A repository that holds an encoder and a VAE gets kind `other`. Any LoRA evidence makes the relation `adapter`. A full checkpoint that bundles its own encoder and VAE files stays a checkpoint rather than becoming a part pack. Family ids come from `families::Catalog`, with the group id standing in when only the group is known, and unknown families stay null. `requires` may list `apple-silicon`, `android`, or `unity`. They reflect what the source evidence suggests, and compatibility is never measured.

GGUF file names give the quant tiers, and each tier keeps its full name: `Q4_K_M`, `IQ3_XXS`, `UD-Q4_K_XL`, and so on. Its size adds up every file offering that tier, shards included. One file with no size makes the whole tier's size null. Civitai reports `sizeKB`, converted at 1024 bytes per KB. To get Hugging Face sibling file sizes, repository detail requests pass `blobs=true`. README requests pin the record's commit when there is one.

For Hugging Face, collection means the base record plus four relation lists, each sorted by downloads and capped on its own. A bare base name resolves first to the Hugging Face search result with the most downloads. Civitai is searched with the base repository's name, hyphens and underscores turned into spaces. Versions are kept when their known family or normalized base name matches, and a family group matches any specific family inside it. Uploads on different hosts are always separate identities, and the client never assumes that two uploads hold the same weights.

## Configuration and credentials

Put these keys directly in `[media]`, next to `comfyui_dir`. Leaving one out gives its default.

| Key | Default | Purpose |
| --- | --- | --- |
| `source_cache_ttl_secs` | `21600` | Cache lifetime in seconds. |
| `source_cache_ttl_ceiling_secs` | `86400` | Upper limit on the configured TTL. Zero forces revalidation. |
| `source_relation_limit` | `20` | Results per Hugging Face relation list. |
| `source_search_limit` | `20` | Results per source search. |
| `source_concurrency` | `2` | Most source HTTP requests running at once. |
| `source_retries` | `2` | Retries after HTTP 429 or 503. |
| `source_backoff_ms` | `1000` | First delay of the exponential retry backoff. |
| `source_backoff_ceiling_ms` | `30000` | Longest retry delay. A longer Retry-After stops the request. |
| `source_timeout_secs` | `30` | Timeout for each request. |
| `source_max_response_bytes` | `16777216` | Largest streamed API or README response. |
| `profile_card_chars` | `60000` | Most characters of model card text passed to the profile reader. |
| `civitai_token_env` | `"CIVITAI_API_TOKEN"` | Environment variable that holds the optional token. |
| `civitai_env_file` | unset | Existing env file to read for the configured variable or `CIVITAI_TOKEN`. |

A Civitai token is optional, since public endpoints work without one. The client checks the process environment first, under the configured variable or `CIVITAI_TOKEN`, and falls back to `civitai_env_file`. Failing both, it tries the existing ComfyUI engine's `env` and `env_files`, where a later file overrides an earlier one. The token stays in memory and goes out only as a Civitai bearer header. It never appears in a URL or a cache key. Errors leave out request headers and response bodies.

Cached JSON lives under `<data_dir>/media/sources`. An entry is keyed by API URL and by whether the request was authenticated, and it stores the body along with the fetch time, ETag, and Last-Modified value. Once it expires, the refresh sends whichever conditional headers it has, and an HTTP 304 renews it. Writes land in a temporary file that is then renamed into place. A failed refresh reports the error rather than handing back stale data. Every request identifies itself with the user agent `cogitator`. All of them draw from one concurrency limit and back off within the configured bounds, though a numeric Retry-After value wins over the exponential delay.

## Task cabinet

Opening Media at `#/media` shows one plate per task, in the order `GET /api/v1/media/tasks` returns them. When `GET /api/v1/media/picks` has a researched pick for the task, the plate names it. Without one, the plate shows the first current trending result and labels it as trending, with no pick yet.

Every task also has a shareable page at `#/media/task/<task id>`. It shows the pick's reasons, its machine and license notes, the alternatives, and the newest contenders. Below them sit three lists, Trending now, Rising this month, and New releases, filled from `GET /api/v1/media/trending?task=<id>&window=<now|rising|new>&limit=12`. Rows keep the order the API returns. Each row shows 30-day downloads, likes, age, and snapshot changes, plus the share of lifetime downloads that came this month when that share is known. A missing count reads unknown. While fewer than two days of snapshots are stored, one muted line below the lists says that change figures need more history. The page reports a failed source and notes when Civitai was reached anonymously, and a source the task does not query gets no notice.

The Installed tab is the model grid. Families reads the existing bundles route, and Browse all opens the existing browser. This checkout has no job form, so Use model just saves the installed file id under `cab.media.use` for the next job. The platform filters in `cab.media.runs` and the applied selections in `cab.media.loras.<installed id>` are left alone. Get model opens the model page, where an uninstalled model has a link to its source. Nothing here starts an install.

Development fixtures appear only when the address has `?fixture=1` or a route answers HTTP 404, and the pages label that data as sample data. Any other failure shows an empty or unavailable state with Retry. The labels and fixture text for the task pages live in the `MEDIA_T` table in `ui/fixtures.js`. The service-worker shell cache carries the c7c revision and the existing asset build stamp.

## Verification

The normal tests use the recorded Klein relation lists, a small Civitai response fixture, and local HTTP servers. Between them they cover classification, the JSON contract, version popularity, quant sizes, anonymous access, partial failures, cache reuse across client restarts, conditional refresh, retries, response limits, concurrency, and gateway authentication. The fixture copy is at `tests/fixtures/klein-variants.sample.json`. Tests never write to the source plan file. One test, `sources::tests::live_klein_variants`, hits the public APIs, so it is ignored unless you select it by name.

For the upstream APIs, see the [Hugging Face Hub API](https://huggingface.co/docs/hub/api) and the [Civitai REST API](https://developer.civitai.com/site/reference).

## Task activity routes

Like the other media routes, these take the Bearer key and need the Infer scope. `trending::TASKS` defines all ten tasks in one place: label, blurb, input and output types, source mappings, and whether the task is runnable. Change-video is on the list because of a public Hugging Face lookup on 2026-10-17. That lookup returned `akatz-ai/MiniMax-H3-Character-Swap-LoRA` with `pipeline_tag: "video-to-video"`.

- `GET /api/v1/media/tasks` returns `{tasks: [Task], fetched_at}`, in the shared task order. Each Task has `{id, label, blurb, input, output, hf_pipeline_tags, civitai_types, runnable}`.
- `GET /api/v1/media/trending?task=<task-id>&window=now|rising|new&limit=12` returns `{task, window, items, status: {state, since, days_collected}, fetched_at, sources: {huggingface, civitai}}`. The window defaults to `now`, and any name other than now, rising, or new fails validation. The limit defaults to 12 and must be from 1 to 50. A bad query gets HTTP 400 with `{error: {message, code: "source_error"}}`, where the message reads "This trending query is invalid. It needs a listed task, a window (now, rising, or new), and a limit from 1 to 50."
- `GET /api/v1/media/picks` returns the validated local picks document, covered under Picks file.

An activity Item has `{id, source, name, maker, url, kind, downloads, downloads_total, momentum, likes, trend_score, age_days, change: {downloads, likes}, thumbnail}`. Its source is `hf` or `civitai`, and any field the source does not state is null. Hugging Face ids take the form `hf:owner/repo`. Civitai ids here are model ids such as `civitai:123`, as the task contract requires, while the variant and model-card routes keep using version ids such as `civitai:123:456`.

Kind depends on the source. On Hugging Face, a record that names a parent base_model is a `finetune`, one with an explicitly empty base_model or a base relation is `base`, and anything else is `other`. On Civitai, a LORA is `lora` and every other type is `other`. Age is the number of complete days since release, and it stays null when the release date is missing. Hugging Face takes the release date from createdAt. Civitai takes it from the earliest valid version's publishedAt and takes the thumbnail from the newest version's first image. The internal updated_days field comes from lastModified on Hugging Face and from the newest version's publishedAt on Civitai. Source URLs in an Item always point at the public site, even when the client talks to a test or mirror endpoint.

To build `now`, Hugging Face is queried by `pipeline_tag` with `sort=trendingScore` and `direction=-1`. The request expands trendingScore, downloads, downloadsAllTime, likes, createdAt, lastModified, tags, and cardData. Civitai is queried with the task's types, `sort=Most Downloaded`, and `period=Week`. Make-picture is the only task that queries Civitai at all, and only for Checkpoint models. If an id shows up under more than one pipeline tag, it is listed once.

Ranking for `now` uses `ln(1 + signal) + 2 / (1 + updated_days / 7) + 1 / (1 + age_days / 30)`. The signal is the nonnegative trendingScore on Hugging Face and the week's download count on Civitai. A missing signal counts as zero, a missing date earns no recency bonus, and ties go by id. The score is a way to find models worth a look. It blends different signals from different hosts, so a Hugging Face score and a Civitai score do not measure activity on the same scale. The response also carries the source's own trend_score, which is null for Civitai because Civitai has none.

Every window normalizes downloads to the rolling 30-day count on Hugging Face or the Month count on Civitai. The downloads_total field holds lifetime downloads. Momentum is downloads / downloads_total, clamped to 0 through 1, and it is null when either counter is missing or the lifetime total is zero. Hugging Face list records carry both counters. Civitai provides the lifetime counter only through model details, which are fetched for rising candidates, so it stays null wherever no detail is fetched. In `now`, Civitai downloads come from the Month top-100 records and are filled in only for ids that also appear in the Week pool. Other Week rows keep downloads null, and their weekly ranking signal does not change. Likes are lifetime on Hugging Face. On Civitai they are the period-scoped thumbsUpCount, Week for `now` and Month for `rising` and `new`. Likes from model details never replace list likes.

The `rising` window ranks models older than 30 days by momentum. Its candidates include the top 100 Hugging Face records per pipeline tag by 30-day downloads and the top 100 Civitai records per type by Month downloads. Model-detail lookups go to at most 40 Civitai candidates, the ones with the most Month downloads, with id breaking ties. At most four lookups run at once, and the shared source concurrency limit can lower that number. A failed lookup drops its candidate, and Civitai reports error only when every attempted lookup fails. An empty candidate pool counts as a successful list response. Records aged 30 days or less, records of unknown age, and records with null momentum are left out. The rest rank by momentum * ln(1 + downloads), descending, with id breaking ties.

The `new` window covers models aged 30 days or less. Its candidates are the union of the Hugging Face top-100 lists per pipeline tag, sorted by downloads and by trendingScore, and the Civitai Month top-100 lists per type, sorted by Most Downloaded and by Newest. Rows of unknown age are left out. The rest rank by 30-day downloads, descending, with unknown counts last and id breaking ties. The `now` pools also request 100 records per tag or type. Every window removes duplicate ids before ranking and returns no more than the requested limit.

Each source reports ok, error, off, or no-token. Off means the task does not query that source, and no-token means an anonymous Civitai request worked. A source that answers with an empty list still counts as available. If one source fails, the other source's results stay available, and a pool that succeeded stays usable even when another pool from the same source fails. Status state is ok when at least one source answers successfully and unavailable otherwise. The since and days_collected fields describe stored task observations and do not depend on source availability. Every window attaches snapshot changes when they are available.

Trending lists run on SourceClient's machinery: its disk cache, conditional requests, HTTP client, and bearer handling, plus its concurrency permits, response bounds, retries, and source backoff deadlines. After an HTTP 429 or 503, that source gets a backoff deadline. New network requests to it fail until the deadline passes, but cached source details are still readable. Tokens and their hashes stay out of URLs and cache keys.

## Daily snapshots

Once per UTC day the service saves a snapshot of each task's top items by 30-day activity. It looks for today's file at startup and every 24 hours after that. Files go to `<media store_dir>/trending/snapshots/YYYY-MM-DD.json`. With store_dir unset, these task routes fall back to `<data_dir>/media/models`, which puts the usual picks file at `data/media/models/picks.json`. The samples service has its own default store path. Setting `[media] store_dir` explicitly moves both.

A snapshot looks like `{day: "YYYY-MM-DD", tasks: {"task-id": [{id, downloads, likes}]}}`. Downloads are the rolling 30-day count on Hugging Face and the all-time model-detail downloadCount on Civitai. Likes are lifetime likes on Hugging Face and the all-time detail thumbsUpCount on Civitai. Missing counters stay null. The Month lists choose which models to record, without the rising or new age filters. Existing files keep the same shape and stay readable. Snapshot changes are differences between counters, so a Hugging Face download change is the shift in a rolling count, and a counter can go down.

The worker writes each snapshot to a random temporary file in the snapshot directory, syncs it, and renames it into place. Any source failure cancels that day's write, so a partial response can never become a baseline. While either source is backing off, the worker skips the cycle, and each request checks its own source's backoff too. The next scheduled cycle picks up any missing snapshot. Pruning keeps today's UTC file and the 399 days before it.

In every window, changes compare the oldest and newest task snapshots dated from today minus 90 days through today, both ends included. Downloads and likes are subtracted separately, for ids found in both snapshots. A missing counter gives a null change for that counter, and a negative difference is shown as it is. With fewer than two observations, both changes are null. Changes never affect ranking.

The since field is the UTC midnight of the oldest task observation in Unix seconds, or null when there is none. The days_collected field counts the stored task observations in that range, and a day without a file does not count. If reading the snapshots fails, history is unavailable: since is null, days_collected is zero, and changes are null, while live source results stay usable. No synthetic baseline fills a gap.

The snapshot keys also go directly in `[media]` and deserialize through SourceConfig:

| Key | Default | Bounds and purpose |
| --- | --- | --- |
| `trending_snapshots` | `true` | Enables the service's daily snapshot worker. Existing snapshots remain readable when disabled. |
| `trending_snapshot_top` | `100` | Candidates per task, clamped to 1 through 500. |
| `trending_cache_ttl_secs` | `900` | Trending list cache lifetime, capped at 86400 seconds. Zero revalidates every list request. |

The 400-day retention and the 90-day history range are fixed and have no setting. Concurrency, retry timing, timeouts, and response sizes follow the source_ settings above.

## Picks file

Each pick is a model researched and chosen for its task, stored in `<media store_dir>/picks.json`. The picks route reads that file on every request and never writes to it. With no file, the route returns `{"version":1,"updated":null,"tasks":{}}`. A malformed or unreadable file gets the same empty document plus `"error":"picks.json is unreadable or malformed"`. That error envelope belongs to the picks contract and comes back with HTTP 200.

The file's shape is `{version: 1, updated: <Unix seconds or null>, tasks: {"task-id": {pick: {id, why, machine_note}, alternatives: [{id, why}], newest: [{id, why}], license_note}}}`. An id is either `hf:owner/repo` or `civitai:<positive-model-id>`, and each task key has to name a listed task. Every why is a string. machine_note and license_note can be a string or null. Both alternatives and newest must be present, even as empty arrays. Unknown object fields are ignored and dropped from the response. For a worked example, see the checked-in `data/picks.example.json`, which uses a placeholder id and an ignored note. The service never loads it.

## Task activity verification

The trending tests use local mock sources in place of the public APIs, built from subsets of public list responses recorded on 2026-10-17. They check the task table, the recorded list field subsets, normalized figures, ids, missing counts, and a synthetic Civitai lifetime detail. They also cover earliest-version age, momentum ranking, the 30-day age boundary, candidate unions, bounded detail lookups, snapshot writes and pruning, changes across all windows, history status, picks validation, and gateway authentication. No ordinary test contacts the public APIs.

The task cabinet has a headless DOM fixture check with no dependencies: `node --experimental-vm-modules crates/cogitator/tests/media_ui.mjs`. It loads the real client and page modules and checks task links, list order, momentum text, early history, degraded sources, missing counts, selection storage, blocked storage, tabs, metadata names, and route failures. It does not check browser layout. To verify a change, run `node --check` on each JavaScript file you touched, then run `cargo build --locked --offline`, `cargo test --locked --offline`, and `cargo clippy --locked --offline --all-targets` from the repository root.
