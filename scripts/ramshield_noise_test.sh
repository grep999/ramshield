#!/usr/bin/env bash
# RamShield synthetic telemetry noise test (safe-mode / loopback IPC).
# Run on the ramshield host as root:
#   sudo bash /root/ramshield-noise-test.sh 2>&1 | tee /root/ramshield-noise-test.out
# Uses fake RFC5737 source IP 198.51.100.23; does not touch real clients.
set -euo pipefail

[[ $EUID -eq 0 ]] || { echo "run as root" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 required" >&2; exit 1; }

echo "== 1. service state =="
systemctl is-active ramshield.service || true
systemctl status ramshield.service --no-pager | head -12 || true

echo
echo "== 2. synthetic authenticated telemetry flood (6000 events) =="
python3 - <<'PY'
import hashlib, hmac, json, re, socket, time

cfg = open('/etc/ramshield/config.toml').read()
m = re.search(r'auth_keys\s*=\s*\[\s*"([^"]+)"', cfg)
assert m, "no ipc.auth_keys in /etc/ramshield/config.toml"
key_id, key_hex = m.group(1).split(':', 1)
key = bytes.fromhex(key_hex)
ATTACKER = "198.51.100.23"

def call(req):
    payload = json.dumps(req, separators=(",", ":"), sort_keys=True).encode()
    ts = int(time.time() * 1000)
    sig = hmac.new(key, f"{ts}.{key_id}".encode() + payload, hashlib.sha256).hexdigest()
    frame = dict(req, auth={"key_id": key_id, "ts_ms": ts, "sig": sig})
    line = json.dumps(frame, separators=(",", ":")).encode() + b"\n"
    with socket.create_connection(("127.0.0.1", 7890), timeout=5) as s:
        s.sendall(line)
        resp = s.makefile("rb").readline()
        if not resp:
            raise RuntimeError("empty response from IPC")
        return json.loads(resp)

events = [{"ip": ATTACKER, "bytes": 512, "status_code": 404, "proto_fp": 42}
          for _ in range(500)]
t0 = time.time()
for i in range(12):  # 6000 events total
    r = call({"type": "report_connections", "events": events})
    print(f"batch {i+1}/12: {r}")
print("flush:", call({"type": "flush"}))
time.sleep(2)
print("ip status:", call({"type": "get_ip_stats", "ip": ATTACKER}))
print("stats:", call({"type": "get_stats"}))
print("unblock:", call({"type": "unblock_ip", "ip": ATTACKER}))
time.sleep(1)
print("after unblock:", call({"type": "get_ip_stats", "ip": ATTACKER}))
print(f"elapsed: {time.time() - t0:.2f}s")
PY

echo
echo "== 3. recent service log =="
journalctl -u ramshield.service -n 30 --no-pager || true
echo
echo "DONE; full output copied to /root/ramshield-noise-test.out if run with | tee"
