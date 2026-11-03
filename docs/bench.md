# Bench

`cogitator bench` compares models of any type on the same inputs with the same scoring. A suite is a folder of inputs with reference answers and a list of metrics. A run sends every input of a suite to one model and appends one JSON line to `bench/results.jsonl` in the data folder, never in the repository, so results stay private to the machine. The report prints the latest run of each model on the suite's current version, best first by the suite's first metric.

Suites live in the repository at `bench/<type>/<suite>/suite.toml`, next to an `inputs/` folder and, where needed, an `expected/` folder. Three suites ship. `table-pages` (type document) holds three typeset pages of a 40-row equipment table that continues across pages, uses the chat runner with an image per page, and scores table_f1, then similarity. In `tts-roundtrip` (type speech), a voice model speaks six sentences, then a transcription model listens and the transcript is compared with the sentence. It scores wer, then rtf. `typed-labels` (type judgment) gives twelve short GitHub issue titles, the chat runner asks for one label (bug, feature, question, or docs), and it scores exact. Small decision models such as Laya and Jev make the same kind of typed call, so this suite lets you compare a candidate model with them.

A suite file has `name`, `type`, `version`, `runner`, `description`, and `metrics`, where the first metric ranks the report. Raise `version` whenever inputs or references change, because the report compares only the current version. Chat suites add `prompt`. Tts suites add `judge` and, optionally, `voice`. Each input is one `[[input]]` table with an `id` and then `file`, `text`, `expected` (a reference file in the suite folder), or `expected_text`.

```toml
name = "table-pages"
type = "document"
version = 1
runner = "chat"
description = "Three pages of a 40-row equipment table"
metrics = ["table_f1", "similarity"]
prompt = "Transcribe the table on this page as Markdown."

[[input]]
id = "page-1"
file = "inputs/page-1.png"
expected = "expected/page-1.md"
```

The `chat` runner calls POST /v1/chat/completions at temperature 0. An input with a file is sent as an image after the prompt, and an input with text has the text appended to the prompt. It records completion tokens when the answer reports them. The `asr` runner calls POST /v1/audio/transcriptions with each input's audio file. The `tts` runner calls POST /v1/audio/speech with each input's text as a WAV and saves each clip to `bench/audio/<suite>/<model>/<id>.wav` in the data folder so a person can listen. A judge model, the suite's `judge` or `--judge`, then transcribes the clip. The `command` runner covers a model that is not behind the gateway yet. `--command` gives a shell command that prints the answer, with `{input}` replaced by the input's file path and `{model}` by the model name. The output is the answer, or its `text` field when the command prints a JSON object. `--command` turns any suite whose inputs have files into a command run.

`similarity` is one minus the character edit distance over the longer text, after removing Markdown marks (pipes, hashes, asterisks, backticks) and table rules and collapsing whitespace. A score of 1 means identical. `table_f1` is the F1 of the table cells (the pieces between pipe marks) the answer shares with the reference, counting repeats, so any Markdown table layout scores the same. `wer` is word error rate: word edits divided by the reference's word count, ignoring case and punctuation. Lower is better, and it can exceed 1. `rtf` is real time factor, generation seconds divided by audio seconds, for tts suites only. Lower is better. Failed inputs are listed with their error and left out of the averages.

`exact` is 1 when the first word of the answer matches the first word of the reference, ignoring case and punctuation, and 0 otherwise. It fits suites whose answer is a label such as yes, no, or a category name.

```sh
cogitator bench ls
cogitator bench run table-pages --model gemma-4-12b-it-qat --quant q4
cogitator bench run tts-roundtrip --model <voice model> --judge <transcription model>
cogitator bench run table-pages --model unlimited-ocr-2 --command "python bench_page.py model {input}"
cogitator bench report table-pages
```

Runs through the gateway need an infer key in `COGITATOR_KEY` or `COGITATOR_KEY_FILE`. Use class low so a run never evicts a model someone else is using. The load gate applies to a bench run like any other request, so a run on a busy desktop fails its inputs with the gate's message instead of forcing a load.

Each run records the suite version, model, quant, judge, host, build, the machine's free and total video memory before the run, seconds per input, tokens per second when reported, and the failure count.
