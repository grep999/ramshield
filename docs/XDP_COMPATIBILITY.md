# XDP compatibility

Which hosts actually attach the XDP program, and in which mode. Every row is
a claim about someone else's kernel, so nothing goes in here without a dated
run on that host.

## Current state

| Provider | Kernel | `drv` (native) | `skb` (generic) | Verified on | Evidence |
| :--- | :--- | :--- | :--- | :--- | :--- |
| _none yet_ | — | — | — | — | — |

No host is verified. The only XDP evidence in-tree is the `lo` loopback
qualification gate (`xdp_netns_gate` CI job) and `drv`-mode packet-path runs on
the development machine. Treat every provider as untested until its row appears
above with a date and a `scripts/xdp_qualification.sh` transcript.

## Why `drv` may fail on a VPS

`drv` binds the driver's NAPI path. Virtio, Xen and Hyper-V netback expose no
XDP driver hook in most kernels, so attach fails with `Operation not supported`
and RamShield falls back to `skb` or reports XDP inactive. That is a property of
the virtual NIC, not a bug — and it is the single most common deployment
surprise.

Check before installing:

```bash
ethtool -i "$IFACE" | grep -E '^(driver|version)'   # virtio_net => expect skb
ip link show "$IFACE" | grep -o 'xdp' || true
```

## Adding a row (2 minutes)

```bash
cargo build --release --locked --features full
sudo scripts/xdp_qualification.sh          # ELF sanity + attach/detach
sudo scripts/xdp_qual_matrix.sh --live     # enforcement + failure semantics
```

Record: provider, kernel, driver, mode that attached, exit code of both scripts,
date. A row without that is folklore.

## Modes

| Mode | Hook | Packet-rate ceiling | Use |
| :--- | :--- | :--- | :--- |
| `drv` | driver NAPI | highest | bare metal, supported NICs |
| `skb` | generic, after `skb` alloc | low, drops are late | VPS/virtio, containers, testing |
| off | — | none (userspace only) | `xdp.enabled=false`; not a valid `xdp.mode` value |

Above `skb` limits the honest answer is upstream escalation, not more userspace
tuning — see [Boundaries](BOUNDARIES.md).
