# Support

Best effort, no warranty. One maintainer, no SLA, no on-call.

| What | Where |
| :--- | :--- |
| Platform matrix (kernels, distros, XDP modes) | [Support matrix](docs/SUPPORT.md) |
| Installation problems | [Troubleshooting](docs/TROUBLESHOOTING.md) · [Doctor](docs/DOCTOR.md) |
| Security vulnerabilities | [SECURITY.md](SECURITY.md) — private report, do not open an issue |
| Bugs and feature requests | GitHub issues |
| Questions and deployment reports | GitHub Discussions → `Deployments` and `Q&A` |

## Honest scope

RamShield is a single-node L3/L4 ingress defense. If your problem is "the ISP
link is saturated", "the attack is inside HTTP/2", or "I need a managed scrubbing
centre", this project is not the answer — see [Boundaries](docs/BOUNDARIES.md).
Issues asking for those are closed as out of scope, not unanswered.

## Commercial support

A fixed-scope **deployment review** (configuration diff against
`config.baseline.toml`, XDP mode check, capability/rollback check, TTL report)
and an annual support agreement are available on request: open an issue titled
`commercial: <your org>`. Nothing in that offer changes the terms above.
