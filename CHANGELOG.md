# Changelog

## Unreleased

- Resident engines reserve memory while down, configuration checks report resident and warm capacity, and warm status explains why an engine waits.
- Passthrough services try configured peer backups after local load or connection failures and report which peer served the request.

- Cogitator now serves a durable job metadata feed and individual job snapshots, both requiring manage scope. The feed covers requests, media jobs, model loads and evictions, installs, and downloads, and includes caller stamps, local summaries, retry links, and transient progress.
- Share keys restrict gateway access to selected inference and media routes, with a Low or Normal class per model. The share CLI mints join bundles, and the manage API lists shares and replaces their model lists.
