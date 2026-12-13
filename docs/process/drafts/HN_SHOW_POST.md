# Show HN draft — RamShield

Constraints (from launch checklist): first person, lead with the gate, mesh
paragraph present, no numbers, no dig at competitors, exactly one URL.

---

I built RamShield — a single-node DDoS mitigation tool in Rust — and its CI
fails if I overclaim about it.

The gate is a small shell script that runs on every push. It scans the README
and docs for performance claims. Any number next to a throughput unit must
either be backed by published raw data and repeated sessions, or it fails the
build. It also rejects negative claims about other projects unless they cite a
source. The rule it enforces is written down in docs/BOUNDARIES.md: my
benchmark numbers are single-run measurements on my own hardware, and until I
publish raw data and repeated sessions, they are not allowed in the pitch.

That constraint shaped the whole repo. There is no benchmark table on the
front page. There is a page that says what the tool is not
(docs/NOT_FOR.md), a page on how to reproduce every measurement
(docs/REPRODUCE.md), and release artifacts signed with Sigstore plus SBOMs.

What it does: XDP-based filtering with a userspace safe mode, detection from
traffic features rather than threat-intel feeds, and block decisions that
survive a crash via a write-ahead log. Zero external dependencies, air-gapped
by default, MIT licensed.

What it does not do, stated first: it is not a WAF, not a cloud scrubbing
service, and not multi-host. The mesh synchronization path is the weakest
component and I am saying so before anyone else does — open issues #99, #100
and #101 track its problems, including a forgeability concern in the peer
protocol. The supported deployment today is one host. If you need fleet-wide
enforcement, this is not your tool yet.

Repo: https://github.com/grep999/ramshield

Install is one command, works without kernel setup in safe mode, and I would
genuinely like to hear where the boundaries doc is wrong.
