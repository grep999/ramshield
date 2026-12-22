<div align="center">
  <img src="logos/ramshield-logo.svg" alt="RamShield logo" width="128">
  <h1>RamShield</h1>
  <p><strong>Self-hosted Linux ingress defense at the NIC.</strong><br>
  Rust + XDP/eBPF L3/L4 defense for one host: local telemetry, TTL-bounded kernel blocks, WAL durability, and optional eBGP escalation.</p>
  <p>
    <a href="https://github.com/grep999/ramshield/actions/workflows/ci.yml"><img src="https://github.com/grep999/ramshield/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/grep999/ramshield/releases/latest"><img src="https://img.shields.io/github/v/release/grep999/ramshield?label=release" alt="GitHub release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/dashboard.png" alt="RamShield dashboard during a local loopback run: six-stage pipeline, detection and enforcement counters" width="960">
</p>
<p align="center"><sub>Local loopback run on one machine: 13M synthetic IPC events across 13k test IPs. The counters are that run's values, not a benchmark — see <a href="docs/BOUNDARIES.md">Boundaries</a>.</sub></p>

RamShield detects abusive traffic from local telemetry and enforces
TTL-bounded blocks in the kernel. When an attack needs upstream help, the
built-in eBGP speaker signals your router: RTBH (RFC 7999) and FlowSpec
(RFC 8955/8956). Local WAL durability, no cloud account, no reputation
feeds, no subscription. MIT.

Built for self-hosted infrastructure and game-server operators who need
ingress defense they can run, inspect and verify themselves.

| | |
|---|---|
| **Scope** | One Linux host, L3/L4, WAF-free — see [Boundaries](docs/BOUNDARIES.md) |
| **Dataplane** | XDP/eBPF enforcement (`xdp` feature); userspace detection always available |
| **Durability** | Local WAL, checkpoints, recovery proofs |
| **Upstream** | Opt-in eBGP RTBH / FlowSpec speaker (`--features bgp`, `[bgp].enabled`) |
| **Interfaces** | Web dashboard, Prometheus `/metrics`, CLI, authenticated TCP IPC |
| **License** | MIT |

## Quick Start

### One-Command Install

**Requires:** root (XDP/eBPF maps, systemd service, `/usr/local`, `/etc/ramshield`, `/var/lib/ramshield`) — the installer verifies the artifact checksum before unpacking.

The one-liner downloads the release assets for the pinned tag. If that
tag has no published assets (the release job failed — check the tag's workflow
run), build from source instead:

```bash
curl -fsSL https://raw.githubusercontent.com/grep999/ramshield/master/scripts/install.sh | sudo bash -s -- --version 0.7.2
```

### Userspace (non-root)

Downloads the binary to `$HOME/.local/bin`, stores config/state in
`$HOME/.config/ramshield` / `$HOME/.local/share/ramshield`. No kernel
XDP/eBPF blocking — userspace detection and decisions only. Telemetry
proxies feed it events over IPC; nothing forwards or proxies traffic.
Run as a normal user.

```bash
curl -fsSL https://raw.githubusercontent.com/grep999/ramshield/master/scripts/install-user.sh | bash -s -- --version 0.7.2
```

### Pick your route

| Route | Kernel blocking | Root | Pick this when | Entry |
|---|---|---|---|---|
| A. Explore (Docker) | Not verified in containers | No | Look at it in five minutes | `docker compose pull && docker compose up` |
| B. Userspace daemon | No | No | See detection decisions without touching the kernel | `scripts/install-user.sh` |
| C. Kernel test host | Yes, native XDP | Yes | Qualify your NIC/driver on a disposable host first | Build from source, then `xdp.enabled = true` |
| D. System install | Yes, native XDP | Yes | Committed host, systemd-managed, real deployment | `scripts/install.sh` |

Routes A and B never block packets in the kernel. C and D do — and whether
that works on YOUR hardware is recorded in
[XDP_COMPATIBILITY.md](docs/XDP_COMPATIBILITY.md), which currently lists no
verified providers. Read it before choosing C or D.

### Build from source

```bash
git clone https://github.com/grep999/ramshield.git
cd ramshield
cargo build --release --locked --features full
```

`full` is the daemon + XDP path. `mesh` and `bgp` are separate opt-in features
(`--features full,mesh,bgp`).

### Run — No XDP (userspace detection, dev / CI)

```bash
scripts/start_local.sh
```

The script creates a per-user config from the baseline template (unique IPC key,
writable WAL directory under `~/.local/state/ramshield-dev`) and starts the
daemon with `--no-xdp`.

Verify:

```bash
curl -fsS http://127.0.0.1:9999/healthz
source ~/.local/state/ramshield-dev/cli-env
./target/release/ramshield-cli status
```

### Run — With XDP (kernel eBPF dataplane, production)

If enabling SYNPROXY (`[synproxy] enabled = true`), install the required kernel
sysctls first, otherwise startup fails with `SYNPROXY requires net.netfilter.nf_conntrack_tcp_loose=0`:

```bash
sudo install -Dm644 deploy/sysctl.d/99-ramshield-synproxy.conf /etc/sysctl.d/99-ramshield-synproxy.conf
sudo sysctl --system
```

```bash
cp config.baseline.toml config.toml
# edit config.toml: xdp.enabled = true, xdp.interface = "eth0", xdp.mode = "drv"
sudo setcap cap_net_admin,cap_perfmon,cap_bpf=eip ./target/release/ramshield
./target/release/ramshield --config config.toml
```

Verify:

```bash
curl -fsS http://127.0.0.1:9999/healthz
./target/release/ramshield-cli status
```

### Run — Docker

```bash
docker compose up -d --build
curl -fsS http://127.0.0.1:9999/healthz
```

Containers reach `skb` mode only; use the systemd install for the driver hook.
See [XDP compatibility](docs/XDP_COMPATIBILITY.md).

Running it already? Post your host in the [deployments thread](https://github.com/grep999/ramshield/discussions/120) — provider, kernel, XDP mode. It is the only install count this project publishes.

See [Quickstart](docs/QUICKSTART.md) for full setup, [Configuration](docs/CONFIGURATION.md) for settings, and [Dashboard access](docs/DASHBOARD_AUTH.md) for setting the operator password.

## How it works

```mermaid
flowchart LR
    T["proxy / telemetry source"] -->|"JSON/TCP IPC + HMAC"| I["bounded ingest"]
    I --> D["detection<br/>EWMA · CUSUM · pulse · subnet"]
    D --> E["enforcement<br/>TTL · lifecycle"]
    E --> W[("WAL<br/>checkpoint + recovery")]
    E --> X["XDP / eBPF maps"]
    X --> N["network"]
```

Detection runs in userspace. XDP is the enforcement boundary, not the detector.
A block moves through `detection → decision → WAL → enforcement → XDP`; blocks
have TTLs, can be inspected from the CLI, and are removed when they expire.
Enforcement lands in XDP when the dataplane is enabled; otherwise the run is
`skb`-mode or userspace-only and the same decisions still apply.

**Local vs upstream:** RamShield defends the host it runs on. XDP drops
abusive packets at the NIC, before they reach sockets, so the host keeps its
CPU and connection budget during an attack. It cannot clean traffic for
other hosts, and no host software can stop a volumetric attack that
saturates the uplink itself — but you do not have to handle those events by
hand: the opt-in eBGP speaker (`--features bgp`, `[bgp].enabled`) talks to
your upstream router directly, announcing
BLACKHOLE `/32` routes per blocked IP (RTBH, RFC 7999) or pushdown FlowSpec
rules (RFC 8955/8956) as blocks come and go, and withdrawing them on
recovery. That is the standard upstream-escalation path ISPs use; RamShield
automates it instead of leaving you to file a ticket mid-attack. Honest
caveat: the speaker has wire-format fixes and daemon metrics but no
real-peer interop evidence yet — qualify it with your router in a lab first
([Boundaries](docs/BOUNDARIES.md),
[ramshield-bgp](crates/ramshield-bgp/README.md)).

## Operate it from the CLI

<p align="center">
  <img src="docs/screenshots/cli.png" alt="ramshield-cli check, info and stats output against a local daemon" width="760">
</p>

```bash
ramshield-cli status
ramshield-cli stats
ramshield-cli check <ip>
ramshield-cli info <ip>
```

Manual blocks are available too:

```bash
ramshield-cli block <ip> --reason manual --ttl 300
ramshield-cli unblock <ip>
ramshield-cli unblock-cidr <cidr>
```

Health and metrics come from the same local service:

```bash
curl http://127.0.0.1:9999/healthz
curl http://127.0.0.1:9999/metrics
```

The dashboard exposes the XDP state so you can see whether the kernel
dataplane is actually active, alongside detection, enforcement, forecasting
and quarantine views. See [Dashboard access](docs/DASHBOARD_AUTH.md).

## Modules

| Module | Responsibility |
|--------|---------------|
| [ramshield-config](crates/ramshield-config/README.md) | TOML config, validation, env overrides |
| [ramshield-types](crates/ramshield-types/README.md) | IP networks, ConnectionEvent, IpRecord, CGNAT tiers |
| [ramshield-detection](crates/ramshield-detection/README.md) | EWMA + CUSUM + Pulse + Subnet/swarm detection |
| [ramshield-forecasting](crates/ramshield-forecasting/README.md) | Holt-Winters, EWMA/CUSUM, Bayesian forecasting |
| [ramshield-enforcement](crates/ramshield-enforcement/README.md) | XDP projection, reconcile, block-state transition |
| [ramshield-metrics](crates/ramshield-metrics/README.md) | Dashboard snapshot and Prometheus text metrics |
| [ramshield-storage](crates/ramshield-storage/README.md) | WAL, checkpoint, snapshots, recovery |
| [ramshield-mesh](crates/ramshield-mesh/README.md) | CRDT Aworset sync (disabled in production) |
| [ramshield-bgp](crates/ramshield-bgp/README.md) | eBGP RTBH/FlowSpec speaker; opt-in daemon task (`--features bgp`, `[bgp].enabled`) announces BLACKHOLE /32 per blocked IPv4. No real-peer interop evidence yet |
| [ramshield-bgp-intel](crates/ramshield-bgp-intel/README.md) | Prefix Strain Field core: observation → `Decision` + expiring `Intent` (no protocol I/O) |
| [ramshield-xdp](crates/ramshield-xdp/README.md) | eBPF XDP engine (kernel dataplane) |
| [ramshield-protocol](crates/ramshield-protocol/README.md) | IPC JSON framing, HMAC auth, replay store |
| [ramshield-cgnat](crates/ramshield-cgnat/README.md) | CGNAT deployment with shm tables and classification |
| [ramwal](crates/ramwal/README.md) | WAL persistence: append-only log, checkpoints, snapshots |

## Configuration

RamShield uses TOML. Start from the baseline template in the repository:

```text
config.baseline.toml
```

The configuration covers detection, batching, IPC, dashboard, WAL, XDP,
forecasting and memory limits. All config variants derive from the baseline
with surgical overrides. See [Configuration](docs/CONFIGURATION.md).

## Performance & evidence

Numbers are held. [Boundaries](docs/BOUNDARIES.md) allows publishing measured
figures only with raw data and repeated sessions in-tree; that evidence is not
published yet, so this README quotes none. What ships instead is the harness:

- [Reproduce](docs/REPRODUCE.md) — exact commands, environment capture, evidence rules
- [Benchmarks (archived, do not cite)](docs/archive/BENCHMARKS_0.3.4.md)
- `cargo bench --bench hot_paths` · `cargo bench --bench field_day`

WAL group commit, detection and the idempotent decision cache have benchmarks.
The XDP path has no bench in-tree; it is qualified by `scripts/xdp_netns_smoke.sh`.
Run the benches on your hardware instead of trusting a table.

## How it compares

Feature-level, sourced comparison: [Engine comparison](docs/ENGINE_COMPARISON.md).
This README ranks no named third-party product, because unmeasured comparative
claims do not survive review.

### Where RamShield wins and loses

- **Wins:** sovereign single-host deployment; blocking in the kernel path;
  crash-durable WAL; no external feed or cloud account required.
- **Loses, stated plainly:** cannot absorb an attack that saturates the ISP
  uplink — that needs upstream FlowSpec/RTBH escalation, and the in-tree speaker
  has no real-peer interop evidence yet; no community reputation feed; not a WAF.

## Threat-intelligence independence

RamShield does not depend on community IP reputation or a shared public ban feed. Enforcement decisions are derived from first-party local telemetry, authenticated peer signals from a mesh you operate (opt-in, experimental), or explicit operator action. Community reputation is intentionally excluded from the authoritative enforcement vocabulary, so a feed outage cannot disable detection and an external reputation score cannot silently become a block decision.

This is deliberate: RamShield learns from the protected system and the peers you
explicitly add to it, rather than outsourcing the security boundary to a global
reputation service.

## Security gateway pieces

AF_PACKET telemetry (`src/engine/native.rs`), SYNPROXY (`src/engine/synproxy.rs`)
and the XDP dataplane are the parts that actually exist in this tree; the
optional BGP speaker is behind `--features bgp` and has no real-peer interop
evidence. Bounded HTTP inspection is described in `docs/SECURITY_GATEWAY.md` but
is not part of the defense claim here — see [Boundaries](docs/BOUNDARIES.md).

## Documentation

[Quickstart](docs/QUICKSTART.md) · [Support](SUPPORT.md) · [Doctor](docs/DOCTOR.md) · [Demo transcript](docs/DEMO_TRANSCRIPT.md) · [Operations](docs/OPERATIONS.md) · [Configuration](docs/CONFIGURATION.md) · [Dashboard access](docs/DASHBOARD_AUTH.md) · [Architecture](docs/ARCHITECTURE.md) · [XDP compatibility](docs/XDP_COMPATIBILITY.md) · [Uninstall](docs/UNINSTALL.md) · [Engine comparison](docs/ENGINE_COMPARISON.md) · [Boundaries](docs/BOUNDARIES.md) · [Reproduce](docs/REPRODUCE.md) · [Troubleshooting](docs/TROUBLESHOOTING.md) · [Development](docs/DEVELOPMENT.md)

## Development

```bash
cargo test --workspace --locked --features full
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --features full -- -D warnings
```

See [Development](docs/DEVELOPMENT.md).

## License

MIT
