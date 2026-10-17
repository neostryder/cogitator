# Model profiles

The profile pipeline accepts source data as arguments. It does not fetch cards, samples, discussions, or leaderboards. A source client calls `collect` and `ProfileService::submit`, or posts the same `ProfileInput` JSON to the refresh route. The source revision must change when the card, its availability, or source metadata changes. The caller supplies measured fields separately from stated fields.

`GET /api/v1/media/profile?id=<variant id>` returns a cached `Profile` with status 200, or `{"id":"...","state":"queued"}` with status 202. An unknown id creates a request record under `profiles/requests`; the source client must supply its input before reading can begin. `POST /api/v1/media/profile/refresh` accepts the input below and returns status 202. Both routes require the existing Infer scope, which Manage keys also allow. A refresh with unchanged cache keys reuses the reading. A refresh is not a request to spend another reading on the same card.

```json
{
  "id": "unsloth/FLUX.2-klein-4B-GGUF",
  "source_revision": "upstream-revision",
  "card_text": "The card text supplied by the source client.",
  "card_access": "available",
  "stated": {
    "identity": {
      "name": "FLUX.2 Klein 4B GGUF",
      "maker": "unsloth",
      "source_ids": {"hugging_face_repo": "unsloth/FLUX.2-klein-4B-GGUF"},
      "quant_tiers": [{"precision": "Q4_K_M", "size_bytes": 2048}]
    },
    "popularity": {"downloads": 369398, "likes": 235},
    "specializations": [],
    "quality_signals": []
  },
  "computed": {
    "identity": {"format": "gguf", "precision": "Q4_K_M"},
    "fit": {"size_on_disk_bytes": 2048, "gpu_placement": "partly"},
    "quality_signals": []
  },
  "second_opinion": false
}
```

The example sizes illustrate the contract and do not describe the named model's actual files. `card_access` is `available`, `gated`, or `unsupported_language`. Empty, gated, and unsupported cards skip all readers and produce stated and computed fields with `missing_reason`. The source client identifies unsupported languages; the pipeline does not guess a language from the text.

The profile has these top-level keys: `id`, `source_revision`, `schema_version`, `reader_version`, `identity`, `popularity`, `specializations`, `difference`, `good_at`, `weak_at`, `watch_out`, `fit`, `quality_signals`, and `missing_reason`. Missing scalar groups contain no entry for the missing field. Missing lists are empty, and missing `difference` and `missing_reason` are null. The UI should label missing values plainly.

Every populated field uses `{"value":...,"source":"stated"}`, `{"value":...,"source":"computed"}`, or `{"value":...,"source":"inferred","confidence":0.8,"quote":"Supporting card sentence."}`. `alternatives` appears only when two readings disagree about a scalar. Each alternative is another field object with its own quote and confidence. Both confidences are halved when the values disagree. Lists retain both readings' distinct entries and halve their confidences when their values or order disagree. The pipeline checks both readings against the card independently. Confidence and specialization scores are numbers from zero to one; they are judgments, not measured probabilities.

| Group | Keys and value types |
| --- | --- |
| `identity` | Strings: `name`, `maker`, `family`, `base_model`, `version`, `kind`, `format`, `precision`, `license`, `release_date`, and `last_update`. Boolean: `gated`. Object: `source_ids`, with string `hugging_face_repo` and nonnegative integer `civitai_model_id` and `civitai_version_id`. Array: `quant_tiers`, with `{precision, size_bytes}` objects. |
| `popularity` | Nonnegative integers: `downloads`, `likes`, `thumbs_up`, `lora_count`, and `variant_count`. Number: `trend_30_days`, as the source's percentage change. |
| `specializations` | An array of field objects whose values are `{tag, score}`. `data/profile_tags.json` defines the closed tag set and its descriptions. |
| `difference` | A field object whose value is one sentence, or null. |
| `good_at`, `weak_at`, `watch_out` | Arrays of field objects with string values. |
| `fit` | Nonnegative integers: `size_on_disk_bytes` and `memory_needed_bytes`. Strings: `gpu_placement` (`fully`, `partly`, or `none`), `speed_class`, and `setting` (the typical setting used for the measurement). Every entry has source `computed`. |
| `quality_signals` | An array of field objects with `{kind, name, value, inherited_from, attribution}` values. `kind` is `leaderboard`, `maker_claim`, or `comparison_render`. `value` holds the source's JSON result. `inherited_from` names the base model when a published rank belongs to that model. `attribution` holds required source attribution. Both optional fields are null when absent. |

The pipeline accepts public ranks only as supplied source data. It accepts comparison renders only as computed data. A reading may infer only `maker_claim` quality signals with a matching quote; it cannot invent public ranks or silently inherit them. No leaderboard client or render pipeline is included here. Computed identity and quality values override matching stated and inferred values. Stated identity values override readings. Popularity is stated only. The reader cannot infer format, precision, source ids, quant tiers, gating, popularity, or fit. Unknown fields and fields with incompatible JSON types are dropped. The quote check collapses whitespace and preserves case. It proves that the quote exists, not that a reading correctly interprets it.

The `Reader` trait supplies a version and strict JSON output. `LocalReader` uses the existing manager's `summarize` role with class Low, keeps its lease until the response is read, uses the engine's upstream model name and body defaults, and calls only localhost. The prompt treats card text as untrusted input. The pipeline rejects malformed JSON and unknown reading keys. A failed reading remains queued and consumes an hourly attempt. The queue retries while budget remains.

The worker uses the existing load gate, including its pause and game checks. Without a configured gate, it uses system idle sensing with a 300-second threshold. A reading starts only in the idle window. Missing-card profiles require no reading and can complete while the owner is present. An in-flight reading is allowed to finish when the owner returns, as with other background generation. Worker input files survive a restart; the first profile request or submission starts the worker again.

The optional `[media] store_dir` setting chooses the store. Its default for profiles is `<data_dir>/media/models`. The store's optional `profile_config.json` uses `{"profiles_per_hour":12,"reader_version":"card-reader-v1"}`. The hourly limit defaults to 12, has a ceiling of 120, and accepts zero to disable card reading. The reader version includes a fingerprint of the configured summarize engines. The owner changes `reader_version` when a reader or its weights change without a configuration change. Invalid or unreadable configuration disables card reading. Configuration is loaded when the gateway state opens; a service restart applies changes.

The disk cache under `<store_dir>/profiles/cache` uses the variant id and `(source_revision, schema_version, reader_version)`. It stores checked readings, not machine fit, so a cache hit rebuilds the profile using current stated and computed input. The cache never calls the reader for an unchanged key. The rolling hourly attempt timestamps live in `profiles/reading_times.json` and survive restarts. The pipeline serializes work within one service instance; one Cogitator process must own a store. This slice does not prune old cache revisions.

`SecondOpinion`, `TagSpecialization`, and `RankVariants` are extension traits with `NoopHooks` defaults. `Pipeline::with_hooks` injects a second reader and specialization tagger. A second opinion runs only when `second_opinion` is requested, in the idle window and within the profile budget. A later second opinion reuses the primary reading. The caller changes its source revision if it needs another opinion after one has already been checked. A tagger's output must pass the same quote and tag checks. A rank implementation receives per-variant profiles and returns `{id, score, reason}`, or no recommendation. Its reason should name the deciding evidence, and a margin under five points must preserve input order. The default makes no recommendation. No second model, ranking engine, or taste engine is implemented.

Choice producers call `append_choice(store_dir, event)` after the owner actually keeps, installs, or deletes a variant. This slice defines the writer and does not attach it to future install or delete flows. The writer appends one JSON object and newline to `<store_dir>/profile_choices.jsonl` and flushes the file's data. Existing records are never rewritten. The records remain local and are not sent to another session or service.

```json
{"schema_version":1,"timestamp_ms":1792260000000,"event":"keep","variant_id":"unsloth/FLUX.2-klein-4B-GGUF","source_revision":"upstream-revision","task":"text-to-image","machine":"owner-desktop"}
```

`event` is `keep`, `install`, or `delete`; `timestamp_ms` is milliseconds since the Unix epoch. `variant_id` and `source_revision` identify the choice. `task` and `machine` are optional strings, represented as null when absent. Consumers must reject or skip unknown schema versions and can resume from their own JSONL byte offsets. The file records choices without training or sharing them.

## Change record

The c4 slice adds the version 1 profile contract, evidence checks, local role reader, optional judgment hooks, store cache, idle queue, hourly cap, authenticated profile routes, and append-only choice event contract. All new tag descriptions and profile status and error messages are drafts for the prose pass.

## Draft prose inventory

The prose pass should review every description in `data/profile_tags.json` and the following profile messages. The queue also exposes the state value `queued`.

- "The variant id is required."
- "The source revision is required."
- "The model card is gated. Only stated and computed fields are available."
- "The reader does not support the card's language. Only stated and computed fields are available."
- "The model card is empty. Only stated and computed fields are available."
- "The reader returned no JSON content."
- "The choice event has an invalid version or variant id."
- "The profile configuration could not be read; card reading is disabled."
- "A profile reading failed; the profile remains queued."
- "The profile cache could not be read."
- "The profile refresh could not be queued."
