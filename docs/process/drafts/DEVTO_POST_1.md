# Post #1 draft — dev.to + GitHub Discussion

Title: I built a DDoS tool whose CI fails if it overclaims

---

Most side projects inflate. Mine can't — by construction.

RamShield is a single-node DDoS mitigation tool written in Rust: XDP-based
filtering with a userspace fallback, detection from traffic behavior instead
of threat-intelligence feeds, and block decisions persisted through a
write-ahead log so a crash doesn't forget who it blocked.

The part I want to talk about is not the packet path. It's a shell script.

## The gate

`scripts/claim_guard.sh` runs in CI on every push. It enforces
`docs/BOUNDARIES.md`, which says: any performance number in public copy is
treated as a single-run measurement on my hardware unless raw data and
repeated sessions are published alongside it. Until then, the number may not
appear in the README or the docs a stranger reads first. The script also
blocks unsourced negative claims about other projects — if I write that a
competitor lacks a feature, the row needs a citation or it gets deleted.

It caught me more than once. My first README had a throughput line of which I
was proud. The gate failed it, correctly: one run, one machine, no raw data
in the repo. The line came out. What stayed is a benchmarks page marked
"do not cite" and a reproduce page explaining exactly how I measured and why
you shouldn't trust it yet.

## Why this matters for security tools especially

Security tools are marketed on numbers. "Billion packets per second" is a
genre. When a solo developer publishes one, the honest version is: I ran one
test, on one box, once, and I'm telling you the biggest number. A hostile
reader — or a competitor's engineer — can take that apart in one comment. The
gate exists so that the repo itself refuses to hand them the ammunition.

## What the tool is, and is not

Is: single-host Linux mitigation, no cloud dependency, air-gapped by default,
zero external dependencies, MIT. Releases are Sigstore-signed with SBOMs.

Is not: a WAF, a cloud scrubbing service, or a multi-node system. The mesh
synchronization path is the weakest component and I say so in the README —
open issues #99, #100 and #101 track it, including a protocol forgeability
concern I haven't fixed yet. Single host is the supported deployment.

## Try it

One command installs a safe-mode userspace build with systemd integration —
no kernel setup required:

https://github.com/grep999/ramshield

If you read docs/BOUNDARIES.md and docs/NOT_FOR.md and think the boundaries
are drawn wrong, that is the most useful comment you can leave.
