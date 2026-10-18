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

Each task has a page at `#/media/task/<task id>`. The page shows pick reasons, machine notes, license notes, alternatives, and newest contenders. The Trending now, Rising this month, and New releases lists use `GET /api/v1/media/trending?task=<id>&window=<now|rising|new>&limit=12` and preserve API order. Rows show lifetime downloads, lifetime likes, release age, and a source rank. Trending now uses the week rank; Rising this month and New releases use the month rank. Missing counts read unknown, and missing ranks have no phrase. A name match adds an Also on Civitai or Also on Hugging Face link and the other source's downloads, likes, and rank alongside the primary figures. A failed source and anonymous Civitai access produce notices; an off source produces no notice.

The Installed tab is the model grid. Families reads the existing bundles route, and Browse all opens the existing browser. This checkout has no job form, so Use model just saves the installed file id under `cab.media.use` for the next job. The platform filters in `cab.media.runs` and the applied selections in `cab.media.loras.<installed id>` are left alone. Get model opens the model page, where an uninstalled model has a link to its source. Nothing here starts an install.

Development fixtures appear only when the address has `?fixture=1` or a route answers HTTP 404, and the pages label that data as sample data. Any other failure shows an empty or unavailable state with Retry. The labels and fixture text for the task pages live in the `MEDIA_T` table in `ui/fixtures.js`. The service-worker shell cache carries the c7d revision and the existing asset build stamp.

## Verification

The normal tests use the recorded Klein relation lists, a small Civitai response fixture, and local HTTP servers. Between them they cover classification, the JSON contract, version popularity, quant sizes, anonymous access, partial failures, cache reuse across client restarts, conditional refresh, retries, response limits, concurrency, and gateway authentication. The fixture copy is at `tests/fixtures/klein-variants.sample.json`. Tests never write to the source plan file. One test, `sources::tests::live_klein_variants`, hits the public APIs, so it is ignored unless you select it by name.

For the upstream APIs, see the [Hugging Face Hub API](https://huggingface.co/docs/hub/api) and the [Civitai REST API](https://developer.civitai.com/site/reference).

## Task activity routes

The task routes require a Bearer key with Infer scope. `trending::TASKS` defines ten tasks with labels, blurbs, input and output types, source mappings, and runnable flags. Make-picture queries Hugging Face text-to-image models and Civitai Checkpoint models. Other tasks query only their listed Hugging Face pipeline tags.

- `GET /api/v1/media/tasks` returns `{tasks: [Task], fetched_at}` in task order. Each Task has `{id, label, blurb, input, output, hf_pipeline_tags, civitai_types, runnable}`.
- `GET /api/v1/media/trending?task=<task-id>&window=now|rising|new&limit=12` returns `{task, window, items, fetched_at, sources: {huggingface, civitai}}`. The window defaults to `now`, and the limit defaults to 12. A task outside the task table, a window outside now, rising, or new, or a limit outside 1 through 50 returns HTTP 400 with `{error: {message, code: "source_error"}}`. The message is "This trending query is invalid. It needs a listed task, a window (now, rising, or new), and a limit from 1 to 50."
- `GET /api/v1/media/picks` returns the validated local picks document described below.

Each Item has `{id, source, name, maker, url, kind, downloads, likes, age_days, week_rank, month_rank, thumbnail, also}`. The source is `hf` or `civitai`. Hugging Face ids use `hf:owner/repo`, and Civitai ids use `civitai:<model-id>`. Source URLs point to the public site even with a mirror endpoint. Maker, counts, age, ranks, and thumbnail are null when unknown. The also list is empty for an unpaired row.

Downloads and likes are lifetime counts on both sources. Hugging Face downloads come from `downloadsAllTime`, and likes come from `likes`. Civitai downloads come from `stats.downloadCount`, and likes come from `stats.thumbsUpCount`. Civitai exposes only lifetime counts in these fields. Its period and sort parameters select models and their order; they do not select a counting period. Hugging Face also exposes a rolling count for the last 30 days, which determines its month list order but is absent from the response figures.

Age is the number of complete days since first release. Hugging Face uses `createdAt`, and Civitai uses the earliest valid `publishedAt` across all model versions. Missing release dates produce null age. Civitai thumbnails use the newest version's first image. Hugging Face kind is finetune for a derivative, base for an explicit base relation or base declaration, and other otherwise. Civitai kind is lora for LORA and other otherwise.

Every window reads week and month lists. Each pool contains at most the top 100 models per task tag or type. Hugging Face requests `pipeline_tag=<tag>&sort=trendingScore&direction=-1` for the week list and `pipeline_tag=<tag>&sort=downloads&direction=-1` for the month list. Civitai requests `types=<type>&sort=Most Downloaded&period=Week` and `types=<type>&sort=Most Downloaded&period=Month`. Every Hugging Face list expands downloadsAllTime, likes, createdAt, tags, and cardData. Tags and cardData support kind classification.

The week_rank and month_rank fields are 1-based positions within each source's lists. Duplicate ids across tags or types retain the smallest position for each rank. A model outside every top-100 pool for a period has null rank for that period. Both sources' pools merge by id before window filtering and scoring. The normalized score is `rank_score(rank) = 1 - (rank - 1) / 100`, with null mapped to zero. Position 1 scores 1.0, and position 100 scores 0.01 on either source.

The now window includes only week-list members and scores each member by `rank_score(week_rank)`. Rows sort by score descending, then `rank_score(month_rank)` descending, then id ascending.

The rising window includes only month-list members with known age greater than 30 days and known lifetime downloads greater than zero. Each member scores `rank_score(month_rank) / ln(1 + downloads)`. Rows sort by score descending, then id ascending. At an equal month rank, a modest lifetime total scores above a large lifetime total.

The new window includes the week and month pools plus the top 100 Hugging Face models per tag with `sort=createdAt&direction=-1` and the top 100 Civitai models per type with `sort=Newest&period=Month`. Only members with known age of 30 days or less remain. Rows sort by lifetime downloads descending, with null counts last, then id ascending. Downloads for these members count downloads since release. A member present only in a newest list can have both ranks null. Integer comparison preserves download ordering at all supported counter sizes.

Name matching occurs after each member passes the window filters and receives its score, before final sorting and limiting. The match key lowercases the name and removes every character outside ASCII a through z and 0 through 9. Keys shorter than five characters never match. Each pair contains one Hugging Face member and one Civitai member; members of the same source never combine. The member with the higher window score supplies the primary row and the pair's sorting score. A score tie selects Hugging Face. For new, lifetime downloads determine the score, and a null count ranks below a known count. If several members share a key, members pair one to one in descending score order, with Hugging Face and then id breaking ties. A name match is not proof that the sources contain the same files.

A paired row keeps every primary field and adds the other member in also as `{source, id, url, downloads, likes, age_days, week_rank, month_rank}`. Each member keeps its own counts, age, and ranks. The pair does not add its counts together or use one member's age to admit another member into rising. The requested limit applies after pairing and sorting.

Each source reports ok, error, no-token, or off. An authenticated successful Civitai request reports ok, and a successful anonymous Civitai request reports no-token. Off means the task does not query the source. Error means none of that source's requested lists succeeds. An empty list counts as success, and a successful pool remains usable when another pool fails. A source failure leaves the other source's results available.

Trending uses SourceClient's disk cache, conditional requests, HTTP client, bearer headers, concurrency permits, response bounds, retries, and source backoff deadlines. An HTTP 429 or 503 sets a deadline for that source, and trending requests fail while it is active. List rows provide all figures needed for ranking. The trending cache lifetime is configured by `trending_cache_ttl_secs` directly in `[media]`, defaults to 900 seconds, and is capped at 86400 seconds. Zero revalidates every list request. Unknown configuration keys are ignored.

## Picks file

Each pick is a model researched and chosen for its task, stored in `<media store_dir>/picks.json`. With store_dir unset, the picks path is `<data_dir>/media/models/picks.json`. The picks route reads that file on every request and never writes to it. With no file, the route returns `{"version":1,"updated":null,"tasks":{}}`. A malformed or unreadable file gets the same empty document plus `"error":"picks.json is unreadable or malformed"`. That error envelope belongs to the picks contract and comes back with HTTP 200.

The file's shape is `{version: 1, updated: <Unix seconds or null>, tasks: {"task-id": {pick: {id, why, machine_note}, alternatives: [{id, why}], newest: [{id, why}], license_note}}}`. An id is either `hf:owner/repo` or `civitai:<positive-model-id>`, and each task key has to name a listed task. Every why is a string. machine_note and license_note can be a string or null. Both alternatives and newest must be present, even as empty arrays. Unknown object fields are ignored and dropped from the response. For a worked example, see the checked-in `data/picks.example.json`, which uses a placeholder id and an ignored note. The service never loads it.

## Task activity verification

The trending tests use local mock sources and subsets of public list responses recorded on 2026-10-17. The tests cover the task table, lifetime figures, earliest-version age, rank positions across pools, normalized scoring, window filtering and ordering, one-to-one name matching, source failures, anonymous access, cache reuse, picks validation, and gateway authentication. The local server rejects requests outside list endpoints, including requests for individual Civitai models. Ordinary tests do not contact public APIs.

The task cabinet has a headless DOM fixture check with no dependencies: `node --experimental-vm-modules crates/cogitator/tests/media_ui.mjs`. The check loads the client and page modules and covers task links, list order, ranks, paired figures, degraded sources, missing counts, selection storage, blocked storage, tabs, metadata names, and route failures. Browser layout requires separate inspection. Verification commands are `node --check` for each edited JavaScript file, `cargo build --locked --offline`, `cargo test --locked --offline`, and `cargo clippy --locked --offline --all-targets` from the repository root.
