# AI use in Cogitator

This file says how AI tools may be used on this repository, and what the running program sends to a model.

## Contributions

A pull request written with help from an AI tool is welcome. If a tool wrote a substantial part of the change, beyond ordinary editor completion, say so in the pull request description. Naming the tool is enough. It does not count against the pull request.

You must be able to explain every line you submit: what it does, why it is needed, and how you checked it. A pull request can be sent back when its author cannot explain it, cannot settle a licensing question, or cannot show that it is tested. Hand-written pull requests are held to the same bar.

Do not give secrets, credentials, or someone else's private prompts to a hosted AI tool as development context. Check a suggested dependency or API against the vendor's own docs before you add it. Cogitator is Apache-2.0. A model's claim that code is original, or safe to reuse, is not evidence that it is.

## The running program

Cogitator serves models on computers the operator configures. A request a client sends is handled by those local engines, or forwarded to a peer gateway the operator listed. The program does not ship with a hosted-model account, and it does not send prompts to a vendor on its own.

Hugging Face and Civitai lookups, when you use the cabinet's discover and media pages, send the query those sites need in order to list public models. A Civitai token, if you set one, is sent only to Civitai. Bench results stay in the data folder on that computer.

## Limits

Passing the test suite does not prove the program has no bugs. This file makes no claim that generative tools are free of error. Open an issue if this file no longer matches what the code does.
