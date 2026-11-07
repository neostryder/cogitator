# Model profiles

The profile pipeline builds a model profile from source data that it receives as arguments. It never fetches cards, samples, discussions, or leaderboards on its own. A source client either calls `collect` and `ProfileService::submit`, or posts the same `ProfileInput` JSON to the refresh route. The source revision must change whenever the card, its availability, or the source metadata changes. The caller supplies measured fields separately from stated fields.

`GET /api/v1/media/profile?id=<variant id>` returns a cached `Profile` with status 200, or `{"id":"...","state":"queued"}` with status 202. An unknown id creates a request record under `profiles/requests`, and reading can begin only after the source client supplies the input for it. `POST /api/v1/media/profile/refresh` takes the input shown below and returns status 202. Both routes need the existing Infer scope, which Manage keys also grant. A refresh whose cache keys have not changed reuses the existing reading instead of spending another reading on the same card.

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

The sizes in this example only illustrate the contract. They do not describe the real files of the named model. `card_access` is `available`, `gated`, or `unsupported_language`. When a card is empty, gated, or in an unsupported language, every reader is skipped and the profile holds only stated and computed fields, with `missing_reason` set. The source client decides which languages are unsupported, and the pipeline never guesses a language from the text.

A profile has these top-level keys: `id`, `source_revision`, `schema_version`, `reader_version`, `identity`, `popularity`, `specializations`, `difference`, `good_at`, `weak_at`, `watch_out`, `fit`, `quality_signals`, and `missing_reason`. When a scalar value is missing, its group simply has no entry for that field. A missing list is empty, and a missing `difference` or `missing_reason` is null. The UI should label missing values plainly.

Every populated field takes one of three forms: `{"value":...,"source":"stated"}`, `{"value":...,"source":"computed"}`, or `{"value":...,"source":"inferred","confidence":0.8,"quote":"Supporting card sentence."}`. `alternatives` appears only when two readings disagree about a scalar. Each alternative is another field object with its own quote and confidence, and both confidences are halved when the values disagree. Lists keep the distinct entries from both readings and halve their confidences when the values or their order disagree. The pipeline checks each reading against the card on its own. Confidence and specialization scores are numbers from zero to one. They are judgments rather than measured probabilities.

| Group | Keys and value types |
| --- | --- |
| `identity` | Strings: `name`, `maker`, `family`, `base_model`, `version`, `kind`, `format`, `precision`, `license`, `release_date`, and `last_update`. Boolean: `gated`. Object: `source_ids`, with string `hugging_face_repo` and nonnegative integers `civitai_model_id` and `civitai_version_id`. Array: `quant_tiers`, made of `{precision, size_bytes}` objects. |
| `popularity` | Nonnegative integers: `downloads`, `likes`, `thumbs_up`, `lora_count`, and `variant_count`. Number: `trend_30_days`, the source's percentage change. |
| `specializations` | An array of field objects whose values are `{tag, score}`. `data/profile_tags.json` defines the closed set of tags and their descriptions. |
| `difference` | A field object whose value is one sentence, or null. |
| `good_at`, `weak_at`, `watch_out` | Arrays of field objects with string values. |
| `fit` | Nonnegative integers: `size_on_disk_bytes` and `memory_needed_bytes`. Strings: `gpu_placement` (`fully`, `partly`, or `none`), `speed_class`, and `setting` (the typical setting used for the measurement). Every entry has source `computed`. |
| `quality_signals` | An array of field objects with `{kind, name, value, inherited_from, attribution}` values. `kind` is `leaderboard`, `maker_claim`, or `comparison_render`. `value` holds the source's JSON result. `inherited_from` names the base model when a published rank belongs to that model. `attribution` holds the attribution the source requires. `inherited_from` and `attribution` are null when absent. |

Public ranks enter the pipeline only as supplied source data, and comparison renders only as computed data. A reading may infer a quality signal only of kind `maker_claim`, and only with a matching quote. It cannot invent public ranks or quietly inherit them. No leaderboard client or render pipeline is included here. Computed identity and quality values override matching stated and inferred values, and stated identity values override readings. Popularity is only ever stated. The reader cannot infer format, precision, source ids, quant tiers, gating, popularity, or fit. Unknown fields, and fields whose JSON type does not match, are dropped. The quote check collapses whitespace and keeps case. Passing it proves the quote is in the card. It does not prove that the reading interpreted the quote correctly.

The `Reader` trait provides a version and strict JSON output. `LocalReader` uses the existing manager's `summarize` role with class Low. It holds its lease until the response has been read, uses the engine's upstream model name and body defaults, and calls only localhost. The prompt treats card text as untrusted input. Malformed JSON and unknown reading keys are rejected. A failed reading stays queued and uses up one hourly attempt, and the queue keeps retrying while budget remains.

The worker uses the existing load gate, including its pause and game checks. When no gate is configured, it falls back to system idle sensing with a 300-second threshold. A reading starts only during the idle window. Profiles for missing cards need no reading, so they can complete while the owner is at the machine. If the owner comes back during a reading, that reading is allowed to finish, the same as other background generation. Worker input files survive a restart, and the first profile request or submission after it starts the worker again.

New queue files wrap the input together with its decoded caller context, so the local request keeps its session and attribution after a restart. The reader still accepts legacy files without context and gives them service attribution. `LocalReader` records each local request in the [job ledger](../../docs/job-ledger.md) and uses a fixed operation summary when the caller supplied none. Card text and the reply stay out of the ledger.

The optional `[media] store_dir` setting picks the store. For profiles it defaults to `<data_dir>/media/models`. The store can hold an optional `profile_config.json` in the form `{"profiles_per_hour":12,"reader_version":"card-reader-v1"}`. The hourly limit defaults to 12 and is capped at 120. Setting it to zero turns card reading off. The reader version includes a fingerprint of the configured summarize engines, so the owner changes `reader_version` by hand when a reader or its weights change without any configuration change. Configuration that is invalid or cannot be read turns card reading off. Configuration loads when the gateway state opens, so changes take effect after a service restart.

The disk cache lives under `<store_dir>/profiles/cache` and is keyed by the variant id and `(source_revision, schema_version, reader_version)`. It stores checked readings but not machine fit, so a cache hit rebuilds the profile from the current stated and computed input. The reader is never called for a key that has not changed. The timestamps of the rolling hourly attempts are kept in `profiles/reading_times.json` and survive restarts. Work is serialized within one service instance, which means a single Cogitator process must own each store. This slice does not prune old cache revisions.

`SecondOpinion`, `TagSpecialization`, and `RankVariants` are extension traits, with `NoopHooks` as their defaults. `Pipeline::with_hooks` injects a second reader and a specialization tagger. A second opinion runs only when `second_opinion` is requested, and then only in the idle window and within the profile budget. A later second opinion reuses the primary reading. To get another opinion after one has been checked, the caller changes its source revision. A tagger's output must pass the same quote and tag checks. A rank implementation receives the profile of each variant and returns either `{id, score, reason}` or no recommendation. The reason should name the evidence that decided it, and a margin under five points must keep the input order. The default makes no recommendation. No second model, ranking engine, or taste engine is implemented.

Choice producers call `append_choice(store_dir, event)` after the owner keeps, installs, or deletes a variant. This slice defines the writer and does not connect it to future install or delete flows. Each call appends one JSON object and a newline to `<store_dir>/profile_choices.jsonl` and flushes the file's data. Existing records are never rewritten. The records stay on this machine and are never sent to another session or service.

```json
{"schema_version":1,"timestamp_ms":1792260000000,"event":"keep","variant_id":"unsloth/FLUX.2-klein-4B-GGUF","source_revision":"upstream-revision","task":"text-to-image","machine":"owner-desktop"}
```

`event` is `keep`, `install`, or `delete`. `timestamp_ms` counts milliseconds since the Unix epoch. `variant_id` and `source_revision` identify the choice. `task` and `machine` are optional strings and are null when absent. Consumers must reject or skip schema versions they do not know, and they can resume from their own JSONL byte offsets. The file only records choices. Nothing trains on it or shares it.

## Change record

The c4 slice adds the version 1 profile contract, evidence checks, the local role reader, optional judgment hooks, the store cache, the idle queue, the hourly cap, authenticated profile routes, and the append-only choice event contract.
