# Model source clients

`sources::SourceClient` gathers stated data about models from the Hugging Face and Civitai APIs. It keeps one `Variant` for each Hugging Face repository or Civitai model version. `variants(base)` returns the route envelope, and `merge(base)` returns its deduplicated `Vec<Variant>`, sorted by downloads from most to fewest and then by id. Variants with no popularity data sort last. `huggingface_model`, `huggingface_relations`, `civitai_model`, `civitai_search`, and `model_card` are public as well, for the profile and sample consumers.

## Routes and JSON

Both routes need the existing Infer scope that media jobs use. Source lookup also works on a host with no media engine, using the default source settings.

- `GET /api/v1/media/variants?base=<repo-or-name>` returns `{base, variants, fetched_at, sources: {huggingface, civitai}}`. The base can also be `civitai:<modelId>` or a plain numeric Civitai model id. In that case the client fetches that model directly and searches Hugging Face for the base name of its first version. Hugging Face status is `ok` or `error`. Civitai status is `ok`, `error`, or `no-token`. `no-token` means the lookup succeeded anonymously without a credential, and its variants are included. If the anonymous lookup fails, the status is `error`. When one source fails, the other source's results stay intact. When a repository detail request fails, the client keeps the relation-list data it already has and marks Hugging Face `error`.
- `GET /api/v1/media/model-card?id=hf:<owner/repo>` or `?id=civitai:<modelId>:<versionId>` returns `{variant, text, card_status, card_data, revision, trained_words, images, fetched_at}`. `text` holds the README as is, or the model and version descriptions joined by two newlines. Civitai descriptions keep their source HTML. `card_status` is `ok`, `missing`, `gated`, or `error`. When the card text is unavailable, `text` is null and the stated model fields are still there. For Hugging Face, `card_data` is the source's `cardData`. For Civitai, `card_data` holds `model` and `version`, including their stated usage permissions. Each image has `{url, nsfwLevel, type, meta}`, which covers whether it is an image or a video and the source's prompt metadata. This client does not download sample media.

Each `Variant` has these fields and no others:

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

`source` is `huggingface` or `civitai`. `relation` is `official`, `quantized`, `finetune`, `adapter`, or `merge`. `kind` is `checkpoint`, `lora`, `text-encoder`, `vae`, or `other`. Identity, classification, and collection fields are always present. Maker, base, popularity, dates, license, gating, NSFW state, pipeline tag, sizes, and family are null when the source does not state them. Civitai model totals never stand in for missing version stats. Civitai does not report Hugging Face gating, so a Civitai variant's `gated` field is null.

Relations, kinds, formats, and platform hints come from heuristics that read source tags, library names, and file names. An FP8 conversion tagged as a finetune becomes `quantized`. A repository that holds an encoder and a VAE becomes kind `other`. Evidence of a LoRA makes the relation `adapter`. The encoder and VAE files bundled with a full checkpoint do not turn it into a part pack. Family ids come from `families::Catalog`, and a group id is used when only the group is known. Unknown families stay null. `requires` can contain `apple-silicon`, `android`, or `unity`. A platform hint reports what the source evidence suggests. It is not a measured compatibility verdict.

Quant tiers come from GGUF file names and keep the full name, such as `Q4_K_M`, `IQ3_XXS`, or `UD-Q4_K_XL`. A tier's size is the total of every file offering that tier, shards included. If any of those files has no size, the tier's size is null. Civitai `sizeKB` values are converted to bytes at 1024 bytes per KB. Repository detail requests pass `blobs=true` to get the sizes of Hugging Face sibling files. README requests use the record's commit when one is available.

Hugging Face collection gathers the base record and four relation lists. Each list is sorted by downloads and capped on its own. A base name first resolves to the Hugging Face search result with the most downloads. Civitai search uses the base repository's name with hyphens and underscores turned into spaces. It then keeps the versions whose known family or normalized base name matches. A family group can match a specific family inside that group. Results from different hosts stay separate identities, and the client never assumes that two uploads contain identical weights.

## Configuration and credentials

These keys go directly in `[media]`, next to `comfyui_dir`. Any key left out uses its default.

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

The process environment takes precedence over `civitai_env_file`, and `CIVITAI_TOKEN` is accepted there too. If neither one supplies a token, the client checks the existing ComfyUI engine's `env` and `env_files`, where later env files take precedence. Tokens stay in memory and are sent only as Civitai bearer headers. A token never goes into a URL or a cache key, and errors never include request headers or response bodies. Public endpoints work without a token.

JSON cache entries live under `<data_dir>/media/sources`, keyed by the API URL and by whether the request was authenticated. Each entry holds the response body, the fetch time, the ETag, and the Last-Modified value. When an entry has expired, the refresh sends both conditional headers if they are available, and an HTTP 304 renews the entry. Cache writes go to a temporary file that is then renamed into place. A failed refresh reports an error and does not quietly serve the expired data. Requests send the user agent `cogitator`, share one concurrency limit, and back off within set bounds. A numeric Retry-After value takes precedence over the exponential delay.

## Task cabinet

Media opens at `#/media` with task plates in the order returned by `GET /api/v1/media/tasks`. A plate names the curated choice from `GET /api/v1/media/picks`, or labels the first current trending result as trending rather than curated. Each task has a shareable `#/media/task/<task id>` address with the pick's reasons, machine and license notes, alternatives, newest contenders, and the now, 30-day, and 90-day lists from `GET /api/v1/media/trending?task=<id>&window=<now|30d|90d>&limit=12`. Rows show the newest models first. Unknown counts stay unknown, collecting windows state the number of days collected, and source failures remain visible alongside available results.

The Installed tab keeps the model grid. Families reads the existing bundles route, and Browse all opens the existing browser. Use saves the installed file id under `cab.media.use` for the next job because this checkout has no job form. It preserves the platform filters in `cab.media.runs` and the applied selections in `cab.media.loras.<installed id>`. Get opens the model page, where an uninstalled model has a source link. No action requests an install.

The three route clients use development fixtures only with `?fixture=1` in the address or an HTTP 404 response, and the pages label sample data. Other failures show empty or unavailable states with Retry. Labels and fixture prose for the task pages live in the `MEDIA_T` table in `ui/fixtures.js`. The service-worker shell cache includes the c7b revision and the existing asset build stamp.

## Verification

The normal tests run against the recorded Klein relation lists, a small Civitai response fixture, and local HTTP servers. They cover classification, the JSON contract, version popularity, quant sizes, anonymous access, partial failures, cache reuse across client restarts, conditional refresh, retries, response limits, concurrency, and gateway authentication. A copy of the fixture is stored at `tests/fixtures/klein-variants.sample.json`, and the source plan file stays read only. The ignored test `sources::tests::live_klein_variants` calls the public APIs and runs only when it is selected explicitly.

For the upstream APIs, see the [Hugging Face Hub API](https://huggingface.co/docs/hub/api) and the [Civitai REST API](https://developer.civitai.com/site/reference).

## Task activity routes

These routes use the same Bearer key and Infer scope as the other media routes. The ten task labels, blurbs, input types, output types, source mappings, and runnable flags live together in `trending::TASKS`. A public Hugging Face lookup on 2026-10-17 returned `akatz-ai/MiniMax-H3-Character-Swap-LoRA` with `pipeline_tag: "video-to-video"`, so the change-video task is included.

- `GET /api/v1/media/tasks` returns `{tasks: [Task], fetched_at}`. Each Task has `{id, label, blurb, input, output, hf_pipeline_tags, civitai_types, runnable}`. The list follows the shared task order.
- `GET /api/v1/media/trending?task=<task-id>&window=now|30d|90d&limit=12` returns `{task, window, items, status: {state, since, days_collected}, fetched_at, sources: {huggingface, civitai}}`. The default window is `now`. The limit defaults to 12 and must be from 1 to 50. Invalid queries return HTTP 400 with `{error: {message, code: "source_error"}}`.
- `GET /api/v1/media/picks` returns the validated local picks document described below.

An activity Item has `{id, source, name, maker, url, kind, downloads, likes, trend_score, age_days, change: {downloads, likes}, thumbnail}`. Source values are `hf` and `civitai`. Hugging Face ids are `hf:owner/repo`. Civitai activity ids are model ids, `civitai:123`, as required by the task contract; the existing variant and model-card routes continue to use version ids, `civitai:123:456`. Missing source facts are null. Hugging Face records carrying a parent base_model become `finetune`; an explicitly empty base_model or base relation becomes `base`; records with no such evidence become `other`. Civitai LORA becomes `lora`, and other Civitai types become `other`. Civitai age and thumbnail come from the version with the newest publishedAt, using its first image. The public source URLs stay independent of any test or mirror endpoint.

For `now`, Hugging Face lists use `pipeline_tag`, `sort=trendingScore`, and `direction=-1`. The expanded fields include trendingScore, downloads, downloadsAllTime, likes, createdAt, lastModified, tags, and cardData. Civitai lists use the task's types, `sort=Most Downloaded`, and `period=Week`. Only make-picture queries Civitai, for Checkpoint models. Other tasks use Hugging Face alone. Duplicate ids from multiple pipeline tags appear once.

The `now` ranking score is `ln(1 + signal) + 2 / (1 + updated_days / 7) + 1 / (1 + age_days / 30)`. The signal is the nonnegative Hugging Face trendingScore or the Civitai week download count. A missing signal contributes zero, and a missing date contributes no recency bonus. Hugging Face lastModified supplies updated_days; Civitai's newest version publishedAt supplies both date terms. This score combines different source signals as a discovery heuristic, rather than a measurement of equal activity across hosts. Ties sort by id. The route returns the source's original trend_score, with null for Civitai.

For `30d`, Hugging Face lists sort by downloads descending, and Civitai lists use `period=Month`. Both sources merge by downloads descending, with unknown counts last and id as the tie breaker. Hugging Face downloads is a rolling 30-day count. The client requests at most the requested limit per tag and source, then caps the merged list. A failed source leaves the other source's items intact. Source states are `ok`, `error`, or `off`, with `no-token` for a successful anonymous Civitai request. If all queried sources fail, the window state is `unavailable`. Successful empty lists return no items. Both live windows have null since, zero days_collected, and null change counters.

Trending lists reuse SourceClient's disk cache, conditional requests, HTTP client, bearer handling, concurrency permits, response bounds, retries, and source backoff deadlines. An HTTP 429 or 503 records a deadline for that source. New network requests to that source fail during its backoff; a cached source detail can still be read. Neither tokens nor token hashes enter URLs or cache keys.

## Daily snapshots and the 90-day window

The service checks for today's UTC snapshot at startup, then checks every 24 hours. When today's file is missing, it gathers each task's top items by 30-day activity. Snapshot files live at `<media store_dir>/trending/snapshots/YYYY-MM-DD.json`. For these task routes, an unset store_dir defaults to `<data_dir>/media/models`, so the usual picks path is `data/media/models/picks.json`. The samples service retains its own existing default store path. An explicit `[media] store_dir` applies to both.

Each snapshot contains `{day: "YYYY-MM-DD", tasks: {"task-id": [{id, downloads, likes}]}}`. Snapshot downloads are cumulative counters: Hugging Face downloadsAllTime and Civitai model-detail downloadCount. The live list's rolling month count only selects the candidates. A missing cumulative counter stays null. Likes are the source's cumulative likes or thumbsUpCount. The worker uses a random temporary file in the snapshot directory, syncs it, and renames it into place. A source failure abandons that day's write so an incomplete source response does not become a baseline. The worker skips a cycle if either source is backing off, and each request also checks its own source's backoff. The next scheduled cycle retries missing snapshots. Snapshot pruning retains the current UTC day and the preceding 399 days.

The `90d` route reads the oldest and newest task snapshots in the inclusive interval from today minus 90 days through today. It subtracts counters only for ids present at both endpoints and ranks by download change, descending, then by id. Negative changes are retained to show upstream corrections. Unknown changes do not enter the ranking. The response uses `collecting` until its endpoint snapshots span 90 days; fewer than two task snapshots produce no items. The since value is the oldest task snapshot's UTC midnight as Unix seconds, and days_collected counts stored task observations within the interval. Missing days do not count as observations. A new installation cannot return a completed 90-day window.

For ranked snapshot ids, the route reads current metadata through the same source client. The Item's change fields hold the snapshot deltas; downloads is null because a current detail counter has a different scope. The current likes value remains the source's stated value. Metadata failures degrade that source, and complete metadata failure returns `unavailable`. Snapshot read errors also return `unavailable`. No synthetic baseline or activity count fills a gap.

The following keys belong directly in `[media]` and deserialize through SourceConfig:

| Key | Default | Bounds and purpose |
| --- | --- | --- |
| `trending_snapshots` | `true` | Enables the service's daily snapshot worker. Existing snapshots remain readable when disabled. |
| `trending_snapshot_top` | `100` | Candidates per task, clamped to 1 through 500. |
| `trending_cache_ttl_secs` | `900` | Trending list cache lifetime, capped at 86400 seconds. Zero revalidates every list request. |

The 400-day retention and 90-day window are fixed contract values. Request concurrency, retry timing, timeouts, and response sizes use the existing source_ settings above.

## Curated picks file

The picks route reads `<media store_dir>/picks.json` for each request and never writes it. A missing file returns `{"version":1,"updated":null,"tasks":{}}`. A malformed or unreadable file returns that empty document plus `"error":"the picks file could not be read"`. This is the picks contract's error envelope, and it returns HTTP 200.

The file has `{version: 1, updated: <Unix seconds or null>, tasks: {"task-id": {pick: {id, why, machine_note}, alternatives: [{id, why}], newest: [{id, why}], license_note}}}`. Ids must be `hf:owner/repo` or `civitai:<positive-model-id>`. Task keys must name a listed task. The why values are strings, and machine_note and license_note are strings or null. The alternatives and newest arrays are required, including when empty. Unknown object fields are ignored and do not appear in the route response. The checked-in `data/picks.example.json` explains the format with a placeholder id and an ignored note; the service does not load it automatically.

## Task activity verification

The trending tests cover the task table, recorded API field subsets, ids, missing counts, newest-version selection, ranking, snapshot writes and pruning, synthetic 90-day changes, collecting states, picks validation, and gateway authentication against local mock sources. The fixture subsets were recorded from public list responses on 2026-10-17. Ordinary tests do not contact the public APIs.

The task cabinet has a dependency-free headless DOM fixture check: `node --experimental-vm-modules crates/cogitator/tests/media_ui.mjs`. It evaluates the actual client and page modules and checks task links, the list order, collecting history, degraded sources, missing counts, selection storage, blocked storage, tabs, metadata names, and route failures. It does not measure browser layout. Run `node --check` on the changed JavaScript files, then run `cargo build --locked --offline` and `cargo test --locked --offline` from the repository root.

## Change record

The c7b slice adds the task-first Media cabinet, shareable task pages, curated picks, three recency lists, source states, one-tap model selection, tabs for installed models and family bundles, the existing browser, development fixtures, and a headless render check.
