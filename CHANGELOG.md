# Changelog

## Unreleased

- Cogitator is released under the Apache License 2.0.
- Bazzite setup defaults to the `cogitator` account and requires the local IPv4 subnet in `LAN`.
- Test servers bind to `127.0.0.1`, and integration fixtures suppress desktop notices and notification commands.
- Share requests support a desktop notice, a local log, and an optional command hook. The classifier watch can write outage and recovery events to stderr or pass them to a command hook.
- Share request command hooks run even when the notification relay accepts the notice.

- Resident engines reserve memory while down, configuration checks report resident and warm capacity, and warm status explains why an engine waits.
- Passthrough services try configured peer backups after local load or connection failures and report which peer served the request.

- Cogitator now serves a durable job metadata feed and individual job snapshots, both requiring manage scope. The feed covers requests, media jobs, model loads and evictions, installs, and downloads, and includes caller stamps, local summaries, retry links, and transient progress.
- Share keys restrict gateway access to selected inference and media routes, with a Low or Normal class per model. The share CLI mints join bundles, and the manage API lists shares and replaces their model lists.
