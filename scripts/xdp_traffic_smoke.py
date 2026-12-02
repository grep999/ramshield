#!/usr/bin/env python3
"""Exercise kernel XDP counters with real Ethernet frames.

Requires: root/CAP_NET_RAW for AF_PACKET, xdp_test0/xdp_test1 veth pair,
RamShield listening on IPC 7890 and dashboard 9999 with XDP enabled.
"""
from __future__ import annotations
import json, socket, struct, time, urllib.request

IPC = ("127.0.0.1", 7890)
DASH = "http://127.0.0.1:9999"
TX_IFACE = "xdp_test1"
SRC_IP = "172.31.42.1"
DST_IP = "192.0.2.1"
DST_MAC = bytes.fromhex("c69793a27b2d")
SRC_MAC = bytes.fromhex("b21b183f5f3c")


def ipc(payload: dict) -> dict:
    with socket.create_connection(IPC, timeout=3) as s:
        s.sendall((json.dumps(payload) + "\n").encode())
        return json.loads(s.recv(65536).split(b"\n", 1)[0])


def frame(src_ip: str, dst_ip: str, seq: int) -> bytes:
    eth = DST_MAC + SRC_MAC + struct.pack("!H", 0x0800)
    payload = struct.pack("!I", seq) + b"ramshield-xdp"
    udp = struct.pack("!HHHH", 40000, 9999, 8 + len(payload), 0) + payload
    ip = struct.pack(
        "!BBHHHBBH4s4s", 0x45, 0, 20 + len(udp), seq & 0xffff,
        0, 64, 17, 0, socket.inet_aton(src_ip), socket.inet_aton(dst_ip)
    )
    return eth + ip + udp


def xdp_counters() -> dict:
    req = urllib.request.Request(f"{DASH}/api/stream")
    with urllib.request.urlopen(req, timeout=4) as r:
        buf = b""
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            buf += r.read(4096)
            for line in buf.splitlines():
                if line.startswith(b"data: "):
                    return json.loads(line[6:])["xdp"]
    raise RuntimeError("no SSE frame")


def send(count: int) -> None:
    s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3))
    s.bind((TX_IFACE, 0))
    packet = frame(SRC_IP, DST_IP, 0)
    for i in range(count):
        s.send(packet[:14] + frame(SRC_IP, DST_IP, i)[14:])
    s.close()


# ── F1/F2 regression: IPv6 extension-chain boundary ───────────────────────
# The BPF parser (classify_l4) is no_std/no_main and cannot run on the host,
# so the boundary is proven by injecting valid frames through the real XDP
# program. Chain lengths are 4-byte multiples (AH: (len+2)*4); 512 is the
# accepted boundary, 516 the first representable over-limit chain.
def _ah(nh: int, size: int) -> bytes:
    assert size % 4 == 0 and size >= 8
    return bytes([nh, size // 4 - 2]) + bytes(size - 2)


def _tcp_syn() -> bytes:
    return struct.pack("!HHIIBBHHH", 40000, 9999, 0, 0, 0x02, 0, 0, 0, 0)


def frame6(ext: bytes, l4: bytes, vlan: int = 0) -> bytes:
    """eth + [vlan tags] + IPv6 base(40) + ext chain + L4. ext must be a
    valid chain whose first next-header selects the L4 header (or 6/TCP)."""
    tags = b"".join(struct.pack("!HH", 0x8100, vlan) for _ in range(vlan))
    inner_etype = struct.pack("!H", 0x86DD)
    etype = 0x8100 if vlan else 0x86DD
    eth = DST_MAC + SRC_MAC + struct.pack("!H", etype) + tags + inner_etype
    nh = 51 if ext else 6
    ip6 = struct.pack("!IHBB", 0x60000000, len(ext) + len(l4), nh, 64) \
        + socket.inet_pton(socket.AF_INET6, "fd00:200::2") \
        + socket.inet_pton(socket.AF_INET6, "fd00:200::1")
    return eth + ip6 + ext + l4


def ext_chain_probe() -> int:
    """Send 512B (accept) and 516B (over-limit -> SYN fallback) chains under
    0..4 VLAN tags; print v6 drop counters. Requires a syn-only autonomous
    config to observe the F2 SYN charge as a v6 drop."""
    before = xdp_counters()
    s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3))
    s.bind((TX_IFACE, 0))
    for vlan in range(5):
        for size in (512, 516):
            ext = _ah(51, size)  # single AH, next-header = AH
            s.send(frame6(ext, _tcp_syn(), vlan))
    s.close()
    time.sleep(1)
    after = xdp_counters()
    print(json.dumps({"before": before, "after": after}, indent=2))
    v6_delta = after["v6_drops_total"] - before["v6_drops_total"]
    print(f"v6_drops delta={v6_delta} (expect >0 with syn-only budget: 516B charges SYN)")
    return 0


def main() -> int:
    import sys
    if "--ext-chain" in sys.argv:
        return ext_chain_probe()
    before = xdp_counters()
    if not before.get("active"):
        raise SystemExit("xdp_active=false; rebuild caps/config before running")
    send(200)
    time.sleep(1)
    passed = xdp_counters()
    ipc({"type": "block_ip", "ip": SRC_IP, "reason": "xdp-smoke", "ttl_secs": 30})
    time.sleep(1)
    send(500)
    time.sleep(1)
    after = xdp_counters()
    print(json.dumps({"before": before, "after_pass": passed, "after_block": after}, indent=2))
    pass_delta = passed["wire_pass_total"] - before["wire_pass_total"]
    drop_delta = (after["v4_drops_total"] - passed["v4_drops_total"])
    if pass_delta <= 0 or drop_delta <= 0:
        print(f"FAIL: pass_delta={pass_delta}, v4_drop_delta={drop_delta}")
        return 1
    print(f"PASS: wire_pass +{pass_delta}, v4_drops +{drop_delta}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
