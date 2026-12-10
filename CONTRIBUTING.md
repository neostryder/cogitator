# Contributing

Cogitator is licensed under the Apache License 2.0. By sending a change you agree that your contribution is available under that license. See [LICENSE](LICENSE).

## What to send

Open an issue before a large change. A small fix can go straight to a pull request. Keep a pull request to one change, and describe what a user of the program would see differently.

The public docs and the cabinet text are part of the product. A change to behavior should update the doc that describes it, in the same pull request.

## Checks

A pull request runs the commands in [.github/workflows/ci.yml](.github/workflows/ci.yml): a locked workspace build, then a locked workspace test. The workflow skips three tests that need a GPU and the model folders on the machine that runs them. A hosted runner has neither. On your own machine, `cargo test --workspace --locked` includes those tests.

Test servers bind to `127.0.0.1`. A nonempty `COGITATOR_NO_NOTIFY` environment variable disables desktop notices and notification commands in a Cogitator process. Integration fixtures disable notices for the gateways they start.

## AI tools

Pull requests written with help from an AI tool are welcome and get the same review as any other. Read [AI_USAGE_POLICY.md](AI_USAGE_POLICY.md) before you send one. You need to be able to explain every line you submit.
