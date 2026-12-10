# Reading page and region images

`POST /v1/cogitator/read` turns page and region images into Markdown text, with a confidence score and a list of the lines where readers disagree.

## Contents

- [Request](#request).
- [Reply](#reply).
- [Effort levels](#effort-levels).
- [Roles](#roles).
- [What the callers do](#what-the-callers-do).

Cogitator handles only the model side of document reading. It reads no PDF text layer and has no PDF dependency. The calling tool (a PDF viewer, media player, vault manager, or similar) reads the text layer where one exists, renders the remaining pages and embedded images to image files, cuts pages into text, table, and figure regions if it can, and sends each page or region to Cogitator.

## Request

Send the request to the gateway with an inference key as a Bearer token:

```
POST /v1/cogitator/read
Authorization: Bearer <inference key>
Content-Type: application/json
```

The JSON body has two fields:

| Field | Required | Value |
|---|---|---|
| `effort` | no | `"fast"`, `"balanced"`, or `"thorough"`. Default `"balanced"`. |
| `regions` | yes | 1 to 40 region objects. |

Each region object has these fields:

| Field | Required | Value |
|---|---|---|
| `id` | yes | Any string. The reply echoes it back. |
| `kind` | no | `"page"`, `"text"`, `"table"`, or `"figure"`. Default `"page"`. |
| `image` | yes | A `data:image/...;base64,...` URL. Other URLs are refused. |
| `context` | no | Text that goes with the region. For a figure, send the caption and nearby text. The model that describes the figure receives it. |

```json
{
  "effort": "balanced",
  "regions": [
    { "id": "p3-table1", "kind": "table", "image": "data:image/png;base64,..." },
    { "id": "p4-fig2", "kind": "figure", "image": "data:image/png;base64,...", "context": "Figure 2: Quarterly sales by region." }
  ]
}
```

## Reply

The reply is JSON with `effort` and `regions`. Regions come back in request order. Each reply region has these fields:

| Field | Value |
|---|---|
| `id` | The `id` from the request. |
| `kind` | The region kind. |
| `text` | The merged reading as Markdown. Tables are Markdown tables. |
| `confidence` | 0.0 to 1.0. |
| `readers` | The roles that contributed, lead reader first. |
| `disagreements` | A list of disagreements, described below. |
| `description` | Optional, figures only. A description of the figure written for someone who cannot see it. This text does not appear on the page and is kept out of `text`. |
| `notes` | Optional list of strings, such as `"read-fast gave a reply that failed the check"`. |

A disagreement has these fields:

| Field | Value |
|---|---|
| `line` | The 1-based line number in `text`, or 0 for a line that only another reader saw and that is not in `text`. |
| `kept` | What `text` says on that line. |
| `alternatives` | A list of objects with `reader` and `text`. |

`confidence` measures how much of the merged text the readers agree on. Readers that agree on every line give 1.0. A region read by one reader alone has a confidence of at most 0.6.

When more than one reader runs, the merge keeps the lead reader's text and has each other reader vote on each lead line. Lines are compared after lower-casing and normalizing spaces and table spacing. Heading marks and bold marks are dropped before the comparison, and a reader that answers with HTML tables (Unlimited-OCR-2 does) has its tables converted to Markdown first. Where two or more other readers agree with each other against the lead, their reading replaces the lead's line and the lead's reading goes into `alternatives`. Otherwise the lead's line stays and the other readings go into `alternatives`. A line that only another reader saw is listed with `line` 0 and is never added to `text`.

## Effort levels

| Effort | Readers |
|---|---|
| `fast` | `read-fast` alone. A reply that fails the plausibility check gets a note and no second reader. |
| `balanced` | `read-fast` first, then `ocr` only when the `read-fast` reply fails the check. |
| `thorough` | `read-fast`, `ocr`, and `read-extra` if the host has one, on every region, merged. `ocr` leads. |

A reply fails the plausibility check when it is empty or under three characters, or, for a table, when it has fewer than three pipe rows or rows of different widths.

These figures come from one desktop run of the dense-and-figures bench suite. The suite has four pages: a 36-row small-print table, a 28 by 9 price grid in very small print, a bar chart page, and a line and pie chart page. Scores compare the merged text against the expected text. The numbers are that run, not a guarantee for every machine.

| Effort | table_f1 | similarity | Time |
|---|---|---|---|
| `fast` | 0.394 | 0.744 | 26 s |
| `balanced` | 0.394 | 0.744 | 26 s |
| `thorough` | 1.000 | 0.805 | 274 s |

`balanced` matched `fast` because every `read-fast` reply passed the check, so `ocr` never ran. In `thorough`, each dense table page took 96 to 106 s. The small model alone read the 36-row table perfectly in 10 s but scored 0.40 similarity on the 9-column grid. With the careful reader merged in, the grid scored 0.996. Figure descriptions passed the rubric 3 of 3 times in that run. To check the descriptions against the rubric, run `python bench/document/dense-and-figures/check_descriptions.py --key-file path/to/infer.key`. You can also provide the key file path in `COGITATOR_KEY_FILE`.

To run a suite through this endpoint, pass the effort level as the model name:

```
cogitator bench run dense-and-figures --model <effort> --runner read --dir bench
```

## Roles

The endpoint uses four roles from `cogitator.toml`:

| Role | Job | Model on that run |
|---|---|---|
| `read-fast` | Small vision model, first reader at every effort. | LFM3-VL-2B |
| `ocr` | Careful reader. Runs on failed checks in `balanced` and on every region in `thorough`. | Unlimited-OCR-2 |
| `read-extra` | Optional third reader that votes in `thorough`. | |
| `describe` | Writes figure descriptions. | |

A host with neither `read-fast` nor `ocr` answers 404 `model_not_found`. If `read-extra` or `describe` is missing, that step is skipped. A reader that cannot answer, because its gate is closed or its engine is down, is skipped and the region gets a note. When no reader answers any region, the reply is 503 `gate_closed`. Roles follow the usual chains, so a role can send its request to another machine.

## What the callers do

The caller does all the PDF work. It reads the text layer where one exists and sends only the pages without one, plus embedded images, rendered to image files. It cuts pages into `text`, `table`, and `figure` regions when it can, since a table region gets the table checks and a figure region gets a `description`. For figures, it sends the caption and nearby text in `context`.

The caller picks `effort` from what the user chose. To save time, it can send a `fast` request first and then a `thorough` request only for the regions whose `confidence` is low or whose `disagreements` list is not empty. On a 503 `gate_closed` reply, the caller retries.
