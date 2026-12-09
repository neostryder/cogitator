# Bench

`cogitator bench` compares models of any type on the same inputs with the same scoring. A suite is a folder of inputs with reference answers and a list of metrics. A run sends every input of a suite to one model and appends one JSON line to `bench/results.jsonl` in the data folder, never in the repository, so results stay private to the machine. The report prints the latest run of each model on the suite's current version, best first by the suite's first metric.

## Contents

- [Suites](#suites).
- [Suite file](#suite-file).
- [Commands](#commands).

## Suites

Suites live in the repository at `bench/<type>/<suite>/suite.toml`, next to an `inputs/` folder and, where a suite has reference text, an `expected/` folder. Seven suites ship.

| Suite | Type | What it asks |
| --- | --- | --- |
| `table-pages` | document | Three typeset pages of a 40-row equipment table. Scores `table_f1`, then `similarity`. |
| `scanned-pages` | document | Those pages after a light scan, a heavy photocopy, and a phone photo. Same scores. |
| `scanned-pages-hard` | document | Six harsher captures of the same pages. Same scores. |
| `dense-and-figures` | document | Four pages: two dense tables and two chart pages. Same scores. |
| `tts-roundtrip` | speech | Six sentences spoken, then transcribed. Scores `wer`, then `rtf`. |
| `typed-labels` | judgment | Twelve issue titles, labeled bug, feature, question, or docs. Scores `exact`. |
| `typed-labels-hard` | judgment | Forty-eight titles that borrow another label's wording. Scores `exact`. |

## Suite file

A suite file has `name`, `type`, `version`, `runner`, `description`, and `metrics`, where the first metric ranks the report. Raise `version` whenever inputs or references change, because the report compares only the current version. Chat suites add `prompt`. Tts suites add `judge` and, optionally, `voice`. Each input is one `[[input]]` table with an `id` and then `file`, `text`, `expected` (a reference file in the suite folder), or `expected_text`.

This is the start of the checked-in `table-pages` suite:

```toml
name = "table-pages"
type = "document"
version = 1
runner = "chat"
description = "Read three typeset pages of a 40-row equipment table that continues across pages, with a heading, a note, and a page number on each."
metrics = ["table_f1", "similarity"]
prompt = "Read this page and write out everything on it as Markdown. Keep tables as Markdown tables with every row and column, and keep the page number."

[[input]]
id = "page-1"
file = "inputs/page_1.png"
expected = "expected/page_1.txt"
```

The `chat` runner calls POST /v1/chat/completions at temperature 0. An input with a file is sent as an image after the prompt, and an input with text has the text appended to the prompt. It records completion tokens when the answer reports them. The `asr` runner calls POST /v1/audio/transcriptions with each input's audio file. The `tts` runner calls POST /v1/audio/speech with each input's text as a WAV and saves each clip to `bench/audio/<suite>/<model>/<id>.wav` in the data folder so a person can listen. A judge model, the suite's `judge` or `--judge`, then transcribes the clip. The `command` runner covers a model that is not behind the gateway yet. `--command` gives a shell command that prints the answer, with `{input}` replaced by the input's file path and `{model}` by the model name. The output is the answer, or its `text` field when the command prints a JSON object. `--command` turns any suite whose inputs have files into a command run.

`similarity` is one minus the character edit distance over the longer text, after removing Markdown marks (pipes, hashes, asterisks, backticks) and table rules and collapsing whitespace. A score of 1 means identical. `table_f1` is the F1 of the table cells (the pieces between pipe marks) the answer shares with the reference, counting repeats, so any Markdown table layout scores the same. `wer` is word error rate: word edits divided by the reference's word count, ignoring case and punctuation. Lower is better, and it can exceed 1. `rtf` is real time factor, generation seconds divided by audio seconds, for tts suites only. Lower is better. Failed inputs are listed with their error and left out of the averages.

`exact` is 1 when the first word of the answer matches the first word of the reference, ignoring case and punctuation, and 0 otherwise. It fits suites whose answer is a label such as yes, no, or a category name.

## Commands

```sh
cogitator bench ls
cogitator bench run table-pages --model gemma-4-12b-it-qat --quant q4
cogitator bench run tts-roundtrip --model <voice model> --judge <transcription model>
cogitator bench run table-pages --model unlimited-ocr-2 --command "python bench_page.py model {input}"
cogitator bench report table-pages
```

Runs through the gateway need an infer key in `COGITATOR_KEY` or `COGITATOR_KEY_FILE`. Use class low so a run never evicts a model someone else is using. The load gate applies to a bench run like any other request, so a run on a busy desktop fails its inputs with the gate's message instead of forcing a load.

Each run records the suite version, model, quant, judge, host, build, the machine's free and total video memory before the run, seconds per input, tokens per second when reported, and the failure count.
