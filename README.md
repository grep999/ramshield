# RamShield — Self-Hosted Linux Ingress Defense

Rust + XDP/eBPF L3/L4 defense for one Linux host. Single binary, local WAL durability, no cloud account, no feed dependency. Not a WAF; see [Boundaries](docs/BOUNDARIES.md).

Detects abusive traffic in userspace and enforces TTL-bounded blocks in the
kernel via XDP/eBPF. For self-hosted/sovereign infra operators who can't afford
enterprise DDoS mitigation. Run it locally or behind your reverse proxy. No
cloud dependency. No subscription. Just Rust.

[![GitHub release](https://img.shields.io/github/v/release/grep999/ramshield?label=release)](https://github.com/grep999/ramshield/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

## One-Command Install

**Requires:** root (XDP/eBPF maps, systemd service, /usr/local, /etc/ramshield, /var/lib/ramshield)

```bash
curl -fsSL https://raw.githubusercontent.com/grep999/ramshield/master/scripts/install.sh | sudo bash -s -- --version 0.7.0
```

### Userspace (non-root)

Downloads binary to `$HOME/.local/bin`, stores config/state in
`$HOME/.config/ramshield` / `$HOME/.local/share/ramshield`.  No kernel
XDP/eBPF blocking — only a userspace proxy.  Run as a normal user.

```bash
curl -fsSL https://raw.githubusercontent.com/grep999/ramshield/master/scripts/install-user.sh | bash -s -- --version 0.7.0
```

## Quick Start

### Build

```bash
git clone https://github.com/grep999/ramshield.git
cd ramshield
cargo build --release --locked --features full
```

### Run — No XDP (userspace proxy, dev / CI)

```bash
cp config.baseline.toml config.toml
RAMSHIELD_AUTONOMOUS__ENABLED=false \
RAMSHIELD_NATIVE_INGEST__ENABLED=false \
RAMSHIELD_SYNPROXY__ENABLED=false \
./target/release/ramshield --config config.toml --no-xdp
```

Verify:
```bash
curl -fsS http://127.0.0.1:9999/healthz
./target/release/ramshield-cli status
```

### Run — With XDP (kernel eBPF dataplane, production)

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

## What happens when traffic turns bad

RamShield collects telemetry, keeps a bounded view of recent activity, and looks for traffic that crosses the configured detection rules.

A block can then move through:

```text
detection
  ↓
decision
  ↓
WAL
  ↓
enforcement
  ↓
XDP
```

Blocks have TTLs, can be inspected from the CLI, and are removed when they expire.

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

## XDP

When XDP is enabled, enforcement happens close to the network interface:

```text
packet
  ↓
NIC
  ↓
XDP
  ├── drop
  └── pass
```

RamShield exposes the XDP state so you can see whether the kernel dataplane is actually active.

## Modules Overview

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

RamShield uses TOML.

A starting point is included in the repository:

```text
config.baseline.toml
```

The configuration covers detection, batching, IPC, dashboard, WAL, XDP, forecasting and memory limits.

See [Configuration](docs/CONFIGURATION.md).

## Observe it

Health:

```bash
curl http://127.0.0.1:9999/healthz
```

Metrics:

```bash
curl http://127.0.0.1:9999/metrics
```

Dashboard and API are available from the same local service.

## Performance

Numbers are held. [Boundaries](docs/BOUNDARIES.md) allows publishing measured
figures only with raw data and repeated sessions in-tree; that evidence is not
published yet, so this README quotes none. What ships instead is the harness:

- [Reproduce](docs/REPRODUCE.md) — exact commands, environment capture, evidence rules
- [Benchmarks](docs/BENCHMARKS.md) — the internal measurement record
- `cargo bench --bench hot_paths` · `cargo bench --bench field_day`

The kernel dataplane, WAL group commit and the idempotent decision cache all
have benchmarks. Run them on your hardware instead of trusting a table.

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
## Threat-intelligence independence

RamShield does not depend on community IP reputation or a shared public ban feed. Enforcement decisions are derived from first-party local telemetry, authenticated peer signals from a mesh you operate (opt-in, experimental), or explicit operator action. Community reputation is intentionally excluded from the authoritative enforcement vocabulary, so a feed outage cannot disable detection and an external reputation score cannot silently become a block decision.

This is deliberate: RamShield learns from the protected system and the peers you
explicitly add to it, rather than outsourcing the security boundary to a global
reputation service.


## Security Gateway Architecture

The 0.6 security gateway closes the proxy-only observation gap with bounded Linux AF_PACKET telemetry, kernel-first XDP/SYNPROXY protection, deterministic bounded HTTP inspection, and optional ExaBGP FlowSpec/RTBH escalation. See `docs/SECURITY_GATEWAY.md`.
