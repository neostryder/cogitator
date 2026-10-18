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
| `search_cache_ttl_secs` | `900` | Catalog pool and candidate cache lifetime, capped at 900 seconds. Zero forces rebuilding and revalidation. |
| `search_floor_downloads` | `50` | Catalog download floor. |
| `search_floor_likes` | `5` | Catalog like floor. |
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

Each task has a page at `#/media/task/<task id>`. It shows the pick's reasons, machine notes, license notes, alternatives, and the newest contenders. Its Trending now, Rising this month, and New releases lists come from `GET /api/v1/media/trending?task=<id>&window=<now|rising|new>&limit=12` and keep the order the API returns. When the host name is known, it appears once above the lists. Each row shows lifetime downloads, then the estimated build size and memory fit, then lifetime likes, release age, and one source rank. The rank is the week rank in Trending now and the month rank in Rising this month and New releases. The size cell names the build, gives the number of known-size builds when there is more than one, and adds a fit phrase that reads clearly without color. A missing count reads unknown, a missing size shows a dash, and a missing rank shows no phrase. The pick, alternatives, and newest contenders get their sizes from the sizes route, and a failed size request shows no notice. When a name matches on the other site, the row adds an Also on Civitai or Also on Hugging Face link with that source's downloads, likes, and rank beside the main figures. That line includes a paired Civitai member's selected size when the list already supplies it. A paired Hugging Face member gets no extra detail lookup, so its line has no size. The page shows a notice when a source fails or when Civitai answers anonymously. A source that is off gets no notice.

The Installed tab is the model grid. Families reads the existing bundles route, and Browse all opens the existing browser. This checkout has no job form, so Use model just saves the installed file id under `cab.media.use` for the next job. The platform filters in `cab.media.runs` and the applied selections in `cab.media.loras.<installed id>` are left alone. Get model opens the model page, where an uninstalled model has a link to its source. Nothing here starts an install.

Development fixtures appear only when the address has `?fixture=1` or a route answers HTTP 404, and the pages label that data as sample data. Any other failure shows an empty or unavailable state with Retry. Labels and fixture text for the task pages live in the `MEDIA_T` table in `ui/fixtures.js`. The service-worker shell cache carries the c7e revision and the existing asset build stamp.

## Verification

The normal tests use the recorded Klein relation lists, a small Civitai response fixture, and local HTTP servers. Between them they cover classification, the JSON contract, version popularity, quant sizes, anonymous access, partial failures, cache reuse across client restarts, conditional refresh, retries, response limits, concurrency, and gateway authentication. The fixture copy is at `tests/fixtures/klein-variants.sample.json`. Tests never write to the source plan file. One test, `sources::tests::live_klein_variants`, hits the public APIs, so it is ignored unless you select it by name.

For the upstream APIs, see the [Hugging Face Hub API](https://huggingface.co/docs/hub/api) and the [Civitai REST API](https://developer.civitai.com/site/reference).

## Task activity routes

The task routes need a Bearer key with the Infer scope. `trending::TASKS` defines all ten tasks, each with a label, blurb, input and output types, source mappings, and a runnable flag. Make-picture queries Hugging Face text-to-image models and Civitai Checkpoint models. Every other task queries only its listed Hugging Face pipeline tags.

- `GET /api/v1/media/tasks` returns `{tasks: [Task], fetched_at}`, with the tasks in task order. Each Task has `{id, label, blurb, input, output, hf_pipeline_tags, civitai_types, runnable}`.
- `GET /api/v1/media/trending?task=<task-id>&window=now|rising|new&limit=12&host=<name>` returns `{task, window, items, host, fetched_at, sources: {huggingface, civitai}}`. The optional host parameter names a known host. An absent or unknown name selects this machine, or the first host when this machine is absent. Host is `{name, budget_mb}`, or null when no host is available. The window defaults to `now` and the limit to 12. A task missing from the task table, a window other than now, rising, or new, or a limit outside 1 through 50 gets HTTP 400 with `{error: {message, code: "source_error"}}`. The message reads "This trending query is invalid. It needs a listed task, a window (now, rising, or new), and a limit from 1 to 50."
- `GET /api/v1/media/sizes?ids=<comma-separated-ids>&host=<name>` returns `{host, sizes: {<id>: size-or-null}, fetched_at}`. The ids parameter holds 1 through 20 ids, each in the form `hf:owner/repo` or `civitai:<positive integer>`. Duplicate ids count toward the limit but appear once in the sizes map. The host is chosen the same way as for trending. Invalid input gets HTTP 400 with `{error: {message, code: "source_error"}}`, and the message reads "Send ids as 1 to 20 comma-separated ids: hf:owner/repo or civitai:<positive integer>." A failed lookup returns null for that id with HTTP 200.
- `GET /api/v1/media/picks` returns the validated local picks document, described below.

Each Item has `{id, source, name, maker, url, kind, downloads, likes, age_days, week_rank, month_rank, thumbnail, size, also, tags, description, base_model, license}`. The source is `hf` or `civitai`. A Hugging Face id looks like `hf:owner/repo`, and a Civitai id looks like `civitai:<model-id>`. The url always points at the public site, even when the client uses a mirror endpoint. Maker, the counts, age, the ranks, and thumbnail are null when unknown. A row with no match on the other site has an empty also list. Size is `{bytes, build, fit, builds}`. The bytes and build fields describe the selected build. Fit is gpu, split, cpu, no, or unknown, and builds is the number of builds with a known size. Size is null when no complete weight build has a known size, and also when the lookup fails. A failed size lookup keeps the row and leaves its source status as it was.

Search fields come from the list responses that are already fetched, so they add no requests. For Hugging Face, tags holds the model's tags minus `endpoints_compatible` and any tag with a `base_model:`, `license:`, or `region:` prefix. For Civitai, tags holds the Civitai tags. Description is a list row's description with HTML tags removed and whitespace collapsed, cut at a word boundary within 400 characters. It is null when the row has none, and Hugging Face cardData never supplies one. Base model is the target of the first Hugging Face `base_model:` tag, with cardData.base_model as the fallback. For Civitai it is the newest version's baseModel. License comes from Hugging Face cardData.license, then from a `license:` tag. Civitai rows have a null license. All four fields have deserialization defaults, so older cached rows still load. A missing tags field becomes an empty list, and the other three become null.

`POST /api/v1/media/similar` needs a Bearer key with the Infer scope. The body is `{query, items: [{id, text}]}`. The query is 1 to 200 characters long, the request carries 1 to 200 items with nonempty ids, and each item's text is at most 800 characters. An invalid body gets HTTP 400 with `{error: {message, code}}`. The route calls the configured `embed` role through the embedding gateway at most twice, once for the query and once for a batch of the item texts not yet cached. The response is `{available: true, scores: {id: number}}`, with cosine scores clamped to 0 through 1. When embedding is missing or unreachable, the route returns HTTP 200 with `available: false` and empty scores. Item vectors sit in a process-wide memory cache keyed by the SHA-256 hash of the text and capped at 2000 entries. When the cache is full, an arbitrary entry is evicted. Vectors are never written to disk.

Downloads and likes are lifetime counts on both sites. Hugging Face supplies them as `downloadsAllTime` and `likes`, and Civitai supplies them as `stats.downloadCount` and `stats.thumbsUpCount`. Those Civitai fields only ever hold lifetime counts. Its period and sort parameters choose which models come back and in what order, but they never change the counting period. Hugging Face also has a rolling count for the last 30 days. That count orders its month list and never appears in the response figures.

Age is the number of complete days since first release, and it is null when the release date is missing. Hugging Face takes the date from `createdAt`. Civitai takes the earliest valid `publishedAt` across all of a model's versions. A Civitai thumbnail is the newest version's first image. On Hugging Face, kind is finetune for a derivative, base for an explicit base relation or base declaration, and other for anything else. On Civitai, kind is lora for a LORA and other for anything else.

Every window reads a week list and a month list. Each pool holds at most the top 100 models per task tag or type. For the week list Hugging Face requests `pipeline_tag=<tag>&sort=trendingScore&direction=-1`, and for the month list it requests `pipeline_tag=<tag>&sort=downloads&direction=-1`. Civitai requests `types=<type>&sort=Most Downloaded&period=Week` and `types=<type>&sort=Most Downloaded&period=Month`. Every Hugging Face list expands downloadsAllTime, likes, createdAt, tags, and cardData, and the tags and cardData feed kind classification.

The week_rank and month_rank fields give a model's 1-based position in its own source's lists. When an id appears under more than one tag or type, each rank keeps the smallest position. A model outside every top-100 pool for a period has a null rank for that period. The pools from both sources merge by id before window filtering and scoring. Ranks are normalized with `rank_score(rank) = 1 - (rank - 1) / 100`, and a null rank scores zero. Position 1 scores 1.0 and position 100 scores 0.01 on either source.

The now window holds only week-list members, each scored by `rank_score(week_rank)`. Rows sort by that score, highest first, then by `rank_score(month_rank)`, highest first, then by id ascending.

The rising window holds month-list members whose age is known and over 30 days and whose lifetime downloads are known and above zero. Each member scores `rank_score(month_rank) / ln(1 + downloads)`. Rows sort by score, highest first, then by id ascending. At the same month rank, a model with a modest lifetime total scores above one with a large total.

The new window starts from the week and month pools and adds the top 100 Hugging Face models per tag from `sort=createdAt&direction=-1` and the top 100 Civitai models per type from `sort=Newest&period=Month`. Only members with a known age of 30 days or less stay. Rows sort by lifetime downloads, highest first with null counts last, then by id ascending. For these young models, lifetime downloads are the downloads since release. A model found only in a newest list can have both ranks null. Downloads compare as integers, so the order holds at every supported counter size.

Name matching runs after each member passes the window filters and gets its score, and before the final sort and limit. The match key is the name in lowercase with every character other than ASCII a through z and 0 through 9 removed. Keys shorter than five characters never match. A pair is always one Hugging Face member and one Civitai member, and two members from the same source never combine. The member with the higher window score supplies the main row and the pair's sorting score, and Hugging Face wins a tie. In new the score is lifetime downloads, and a null count ranks below a known one. When several members share a key, they pair one to one in descending score order, with Hugging Face first and then id breaking ties. A shared name does not show that the two sites hold the same files.

A paired row keeps every field of the main member and adds the other member to also as `{source, id, url, downloads, likes, age_days, week_rank, month_rank}`, plus an optional `size_bytes` field with that member's selected weight size when the list already supplies it. Each member keeps its own counts, age, and ranks. Counts are never added together, and one member's age never qualifies the other for rising. The requested limit applies after pairing and sorting.

Each source reports ok, error, no-token, or off. Civitai reports ok after a successful authenticated request and no-token after a successful anonymous one. Off means the task does not query that source. Error means every list requested from that source failed. An empty list counts as a success, and a pool that succeeded stays usable when another pool fails. When one source fails, the other source's results are still returned.

Trending runs on SourceClient's disk cache, conditional requests, HTTP client, bearer headers, concurrency permits, response bounds, retries, and source backoff deadlines. An HTTP 429 or 503 sets a deadline for that source, and trending requests fail until it passes. The list rows carry every figure that ranking needs. The trending cache lifetime is set with `trending_cache_ttl_secs` directly in `[media]`. It defaults to 900 seconds and is capped at 86400 seconds, and a value of zero revalidates every list request. Unknown configuration keys are ignored.

`GET /api/v1/media/search` pages through a task's catalog. It authenticates and picks its host the same way the trending route does, through an optional `host` parameter. Only `task` is required. `q` is plain text of at most 200 characters and defaults to empty. `limit` runs from 1 through 50 and defaults to 50. `sort` is `best`, `downloads`, `likes`, or `new`, with `best` as the default. `floors` and `fold` each take `1` or `0` and default to `1`. For the next page, send the previous response's opaque, URL-safe token as `cursor`. A bad parameter, or a cursor that is malformed or does not match the request, gets HTTP 400 with the usual `{error: {message, code: "source_error"}}` envelope.

The response is `{task, window: "all", items: [Item], host, fetched_at, sources: {huggingface, civitai}, next_cursor: string|null, hidden: {floors: number}}`. Items follow the trending Item contract and can carry a `folded` list of `{id, name, downloads, likes, size?, relation: "quantized"}`. Their sizes stay null until the client asks the sizes route. Neither source reports how many models match, so the response has no total count.

The server keeps one catalog pool for each combination of task, query, sort, floors flag, fold flag, and selected host, and a pool takes at most 1000 distinct source rows. Up to 16 pools stay in memory, with the least recently used evicted first, and each lives for `search_cache_ttl_secs`, capped at 15 minutes. A cursor names its pool and offset and records the boundaries of each fill. That lets an evicted pool be rebuilt in the same fill order and pick up at the same offset, even when the next request asks for a different page size.

The first fill sends three requests for each task tag or type on each source, one per ordering, and takes 100 candidates from each. Hugging Face orders by `downloads`, `likes`, and `trendingScore` with `direction=-1`, and these requests expand `lastModified` along with the usual list fields. Civitai orders by `Most Downloaded`, `Most Liked`, and `Highest Rated`. Each request opens a stream. A Hugging Face stream continues from the cursor in the Link header's next relation, and a Civitai stream continues from `metadata.nextCursor`, so Civitai is never paged by page number. When a page needs more rows, every active stream fetches more, the new candidates merge in, and only the rows not yet served are sorted again. Rows already served keep their positions. `next_cursor` is null once the bounded streams run out and every eligible row has been served. If one source fails, the other source's rows are kept, and a source in backoff gets no more requests until its deadline passes.

Candidates are deduplicated by id, and rows from the two sources merge on the normalized name key that trending already uses. The `best` sort scores a row as `ln(1 + downloads) + 1.2 * ln(1 + likes) + 2.0 * exp(-activity_days / 180) - (1.5 if activity_days > 730 else 0)`, counting a missing download or like total as zero. Ties go to more downloads, then by id ascending. `activity_days` comes from Hugging Face `lastModified` or from the newest Civitai version's `publishedAt`, then that version's `createdAt`. With no activity date the row's release age stands in, and when that is unknown too, the score uses 731 days. `downloads` and `likes` sort by that count, highest first with nulls last, then by id. `new` sorts by release age, youngest first with nulls last, then by id.

Folding happens before floors and scoring. A Hugging Face row tagged `base_model:quantized:owner/repo` folds under `hf:owner/repo` if that base is in the pool, and keeps its own row if the base is missing. The quantized relation is the only one that folds. A row tagged as a finetune, adapter, or merge of another model always stays visible. A folded row still counts for deduplication, takes no page slot, and adds nothing to its parent's counts. `fold=0` keeps quantized rows separate.

With floors on, a row is hidden only when it falls short of both: fewer downloads than `search_floor_downloads` and fewer likes than `search_floor_likes`, where a missing count is zero. The floors default to 50 downloads and 5 likes. `hidden.floors` counts the rows hidden in the part of the candidate pool fetched so far. `floors=0` turns the filter off and reports a hidden count of zero.

## Task size estimates

A build is one loadable group of weight files, with a name and a summed byte size. Hugging Face details come from `/api/models/<repo>?blobs=true`, and each sibling's size comes from `size` or `lfs.size`. GGUF files group by the resolver's quant name, including the `full` fallback, and the sizes of sharded files add together. Any path containing mmproj is left out. Non-GGUF files ending in .safetensors, .ckpt, .pt, .pth, or .bin group by a precision token in the path: nvfp4, mxfp4, fp8 and its variants such as fp8r or fp8_e4m3fn, int8, int4, fp16, bf16, or fp32. Files with no precision token form the default build. A mixed repository keeps both its GGUF and non-GGUF builds. Configs, tokenizer files, documentation, images, and recognized training-state files do not count. If any file in a build has no size, or the sum overflows, the build's size is unknown and the build does not count toward builds.

Civitai builds use only the Model-type files of the newest version by publishedAt. On a date tie, or when the dates are missing, the first listed version is used. Each Model-type file is one build of `sizeKB * 1024` bytes, rounded to the nearest byte. The build name joins metadata.fp and metadata.size when present, as in "fp16 pruned". With neither label, the name comes from metadata.format or the file's format, and it falls back to default. VAE, Training Data, and other file types do not count. Trending rows use the version files they already have, with no detail request, while the sizes route calls `civitai_model(id)`.

The selected build is the largest known-size build whose fit tier is gpu. If no build fits the GPU, the smallest known-size build is selected, and a lone known-size build is always selected. Builds of equal size follow build order: name order on Hugging Face and file order on Civitai. Fit comes from `fit::assess(ceil(bytes / 1_000_000) + fit::COMPUTE_MB, None, host)`, with no attention cache. With no host, a host that is down, or a host with no visible memory budget, fit is unknown, so the smallest known-size build is selected. The host budget is the machine's configured allowance, not the memory free at that moment.

Sizes and fit are estimates based on weight size. Grouping files by precision can merge component weights or alternative packaging, and it does not check what the model really needs to load. Working memory depends on the task, runtime, and settings, and the fixed compute allowance does not cover every media runtime's buffers. These media models get no attention-cache allowance.

Hugging Face detail lookups run only for the rows a response returns, after merging, sorting, and limiting. At most four size lookups run at once across the source client, inside its existing request concurrency limit. They reuse the existing detail cache, conditional requests, and source backoff. Computed builds sit in an optional builds field of the same disk-cache entry as their source response, Civitai list entries included, so there is no separate store. An old cache entry gains computed builds when it is next used, and a refreshed response replaces them. A detail error can set the source's existing backoff deadline, but it leaves the status of the finished list request unchanged.

## Picks file

Each pick is a model researched and chosen for its task. Picks are stored in `<media store_dir>/picks.json`, or in `<data_dir>/media/models/picks.json` when store_dir is unset. The picks route reads that file on every request and never writes to it. With no file, the route returns `{"version":1,"updated":null,"tasks":{}}`. A malformed or unreadable file returns the same empty document plus `"error":"picks.json is unreadable or malformed"`. That error envelope is part of the picks contract and comes back with HTTP 200.

The file's shape is `{version: 1, updated: <Unix seconds or null>, tasks: {"task-id": {pick: {id, why, machine_note}, alternatives: [{id, why}], newest: [{id, why}], license_note}}}`. An id is either `hf:owner/repo` or `civitai:<positive-model-id>`, and each task key has to name a listed task. Every why is a string. machine_note and license_note can be a string or null. Both alternatives and newest must be present, even as empty arrays. Unknown object fields are ignored and dropped from the response. For a worked example, see the checked-in `data/picks.example.json`, which uses a placeholder id and an ignored note. The service never loads it.

## Task activity verification

The trending tests use local mock sources and subsets of public list responses recorded on 2026-10-17. The mock sources supply both list responses and weight-detail fixtures. The tests cover the task table, lifetime figures, earliest-version age, rank positions across pools, normalized scoring, window filtering and ordering, one-to-one name matching, source failures, anonymous access, cache reuse, picks validation, and gateway authentication. They also cover mixed-format builds, component folders, sharded quants, omitted projector files, newest Civitai Model files, best-build selection, unknown hosts, host fallback, size-route validation and authentication, failed lookups, and lookup limits. Trending never requests individual Civitai models, and ordinary tests never contact the public APIs.

The task cabinet has a headless DOM fixture check with no dependencies: `node --experimental-vm-modules crates/cogitator/tests/media_ui.mjs`. It loads the client and page modules and covers task links, list order, ranks, paired figures, degraded sources, missing counts, build sizes and counts, every fit phrase, host labels, quiet size failures, size-route fallbacks, selection storage, blocked storage, tabs, metadata names, and route failures. Browser layout needs a separate look. To verify a change, run `node --check` on each edited JavaScript file, then run `cargo build --locked --offline`, `cargo test --locked --offline`, and `cargo clippy --locked --offline --all-targets` from the repository root.
