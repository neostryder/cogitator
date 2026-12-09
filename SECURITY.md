# Security

Cogitator holds model files, API keys for the gateways it runs, and whatever a client sends in a prompt. Treat a gateway that listens beyond localhost as a private service: put it behind a firewall, and give each client its own key.

## Reporting a vulnerability

Use GitHub private vulnerability reporting on this repository: [Security advisories](https://github.com/neostryder/cogitator/security/advisories/new).

Include the version (`cogitator --version`), the operating system, and enough detail to reproduce the issue. Do not file a public issue for a vulnerability that is not already public. Do not include live keys, tokens, or prompt text from a private workload.

There is no bug-bounty program.
