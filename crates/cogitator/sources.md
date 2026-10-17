# Model source clients

`sources::SourceClient` collects stated data through the Hugging Face and Civitai APIs. It keeps one `Variant` per Hugging Face repository or Civitai model version. `variants(base)` returns the route envelope; `merge(base)` returns its deduplicated `Vec<Variant>`, ordered by downloads descending, then by id. Missing popularity sorts last. `huggingface_model`, `huggingface_relations`, `civitai_model`, `civitai_search`, and `model_card` are also public for the profile and sample consumers.

## Routes and JSON

Both routes require the existing Infer scope used by media jobs. Source lookup also works on a host without a media engine, using default source settings.

- `GET /api/v1/media/variants?base=<repo-or-name>` returns `{base, variants, fetched_at, sources: {huggingface, civitai}}`. The base can also be `civitai:<modelId>` or a numeric Civitai model id; this fetches that model directly and searches Hugging Face using its first version's base name. Hugging Face status is `ok` or `error`. Civitai status is `ok`, `error`, or `no-token`. `no-token` means the anonymous lookup succeeded without a credential; its variants are included. An anonymous failure reports `error`. A failed source leaves the other source's results intact, and a failed repository detail request preserves its relation-list data while marking Hugging Face `error`.
- `GET /api/v1/media/model-card?id=hf:<owner/repo>` or `?id=civitai:<modelId>:<versionId>` returns `{variant, text, card_status, card_data, revision, trained_words, images, fetched_at}`. `text` contains the unmodified README, or the model and version descriptions separated by two newlines. Civitai descriptions retain their source HTML. `card_status` is `ok`, `missing`, `gated`, or `error`; unavailable card text is null while stated model fields remain available. Hugging Face `card_data` is `cardData`; Civitai `card_data` contains `model` and `version`, including their stated usage permissions. Images contain `{url, nsfwLevel, type, meta}`, including image or video type and source prompt metadata. This client does not download sample media.

Each `Variant` contains these exact fields:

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

`source` is `huggingface` or `civitai`. `relation` is `official`, `quantized`, `finetune`, `adapter`, or `merge`. `kind` is `checkpoint`, `lora`, `text-encoder`, `vae`, or `other`. Identity, classification, and collection fields are always present. Maker, base, popularity, dates, license, gating, NSFW state, pipeline tag, sizes, and family are nullable when the source does not state them. Civitai model totals never substitute for missing version stats. Civitai does not state Hugging Face gating, so its `gated` field is null.

Relations, kinds, formats, and platform hints are classification heuristics from source tags, library names, and file names. A finetune tag on an FP8 conversion becomes `quantized`; a repository with an encoder and a VAE becomes kind `other`; LoRA evidence becomes `adapter`. A full checkpoint's included encoder and VAE files do not make it a part pack. Family ids come from `families::Catalog`, including a group id when only the group is known. Unknown families stay null. `requires` can contain `apple-silicon`, `android`, or `unity`. A platform hint describes source evidence, not a measured compatibility verdict.

Quant tiers come from GGUF file names and keep their full names, including `Q4_K_M`, `IQ3_XXS`, or `UD-Q4_K_XL`. A tier's size sums all files offering that tier, including shards. A missing file size makes that tier's size null. Civitai `sizeKB` values become bytes using 1024 bytes per KB. Repository detail requests use `blobs=true` to obtain Hugging Face sibling sizes. README requests use the record's commit when available.

Hugging Face collection includes the base record plus four relation lists, each sorted by downloads and capped separately. A base name first resolves to the highest-download Hugging Face search result. Civitai search uses the base repository's name with hyphens and underscores replaced by spaces, then includes versions with a matching known family or normalized base name. A family group can match a concrete family within that group. Results from different hosts remain distinct identities; the client does not infer that two uploads contain identical weights.

## Configuration and credentials

These keys belong directly in `[media]`, alongside `comfyui_dir`. Every omitted key uses its default.

| Key | Default | Purpose |
| --- | --- | --- |
| `source_cache_ttl_secs` | `21600` | Cache lifetime in seconds. |
| `source_cache_ttl_ceiling_secs` | `86400` | Ceiling applied to the configured TTL; zero forces revalidation. |
| `source_relation_limit` | `20` | Results per Hugging Face relation list. |
| `source_search_limit` | `20` | Results per source search. |
| `source_concurrency` | `2` | Maximum concurrent source HTTP requests. |
| `source_retries` | `2` | Retries after HTTP 429 or 503. |
| `source_backoff_ms` | `1000` | Initial exponential retry delay. |
| `source_backoff_ceiling_ms` | `30000` | Maximum retry delay; a longer Retry-After stops the request. |
| `source_timeout_secs` | `30` | Per-request timeout. |
| `source_max_response_bytes` | `16777216` | Maximum streamed API or README response size. |
| `profile_card_chars` | `60000` | Most characters of model card text handed to the profile reader. |
| `civitai_token_env` | `"CIVITAI_API_TOKEN"` | Environment variable holding the optional token. |
| `civitai_env_file` | unset | Existing env file to read for the configured variable or `CIVITAI_TOKEN`. |

The process environment takes precedence over `civitai_env_file`; `CIVITAI_TOKEN` is also accepted. If neither supplies a token, the client checks the existing ComfyUI engine's `env` and `env_files`, with later env files taking precedence. Tokens stay in memory and are sent only as Civitai bearer headers. The client never adds a token to a URL or cache key, and errors do not include request headers or response bodies. Public endpoints work without a token.

JSON cache entries live under `<data_dir>/media/sources`, keyed by the API URL and whether authentication was used. Each entry contains the response body, fetch time, ETag, and Last-Modified value. Expired entries send both conditional headers when available; HTTP 304 renews the entry. Cache writes use a temporary file and rename. Failed refreshes report an error instead of silently presenting expired data. Requests use user agent `cogitator`, the shared concurrency limit, and bounded backoff. Numeric Retry-After values take precedence over the exponential delay.

## Verification

Normal tests use the recorded Klein relation lists, a small Civitai response fixture, and local HTTP servers. They check classification, the JSON contract, version popularity, quant sizes, anonymous access, partial failures, cache reuse across client restarts, conditional refresh, retries, response limits, concurrency, and gateway authentication. The fixture copy is stored at `tests/fixtures/klein-variants.sample.json`; the source plan file remains read only. The ignored `sources::tests::live_klein_variants` test calls the public APIs when explicitly selected.

The API references are [Hugging Face Hub API](https://huggingface.co/docs/hub/api) and [Civitai REST API](https://developer.civitai.com/site/reference).
