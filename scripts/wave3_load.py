#!/usr/bin/env python3
"""Wave-3 adversarial load tests against the live RamShield daemon.

Researched classes (hive fanout + literature):
  A1 LoDoS/Denial-of-Pleasure: periodic low-rate pulses tuned under thresholds
  A2 shrew-style synchronized short bursts (MSS-sized, high pps, tiny period)
  A3 HTTP/2 Rapid Reset telemetry sim (reset-dominant status mix)
  A4 reflection amplification (DNS/NTP/memcached) — byte-multiplier sim
  A5 cache-busting URL churn (proto_fp churn to defeat fp caches)
  A6 legit flash crowd mixed with attack (discrimination check)
Auth: HMAC envelope from config.prod.toml (serial dispatch, pacing-safe).
"""
import json, re, time, socket, hmac, hashlib, statistics, sys

IPC = ("127.0.0.1", 7890)
cfg = open("/home/m/vehicle_of_rationalism/ramshield/beta/rs/config.prod.toml").read()
KID, KEY = re.search(r'auth_keys\s*=\s*\["([^:]+):([0-9a-f]+)"\]', cfg).groups()

def signed(p):
    line = json.dumps(p, separators=(",", ":"), sort_keys=True, ensure_ascii=False).encode()
    ts = int(time.time() * 1000)
    sig = hmac.new(bytes.fromhex(KEY), f"{ts}.{KID}".encode() + line, hashlib.sha256).hexdigest()
    return json.dumps({"auth": {"key_id": KID, "ts_ms": ts, "sig": sig}, **p},
                      separators=(",", ":"), sort_keys=True, ensure_ascii=False).encode() + b"\n"

def send(line, timeout=5):
    with socket.create_connection(IPC, timeout=timeout) as s:
        s.sendall(line); s.settimeout(timeout)
        b = b""
        while b"\n" not in b:
            c = s.recv(65536)
            if not c: break
            b += c
        return json.loads(b.split(b"\n")[0]) if b else None

def batch(evs):
    return send(signed({"type": "report_connections", "events": evs}))

def counters():
    import urllib.request
    s = json.load(urllib.request.urlopen("http://127.0.0.1:9999/api/snapshot", timeout=3))
    det = s.get("detection", {})
    return {"ing": s.get("events_ingested", 0), "promo": s.get("promotions", 0),
            "blocks": s.get("blocks_applied", 0), "cold": s.get("cold_skipped", 0),
            "shed": s.get("events_shed", 0)}

def delta(name, fn, dur):
    pre, errs0 = counters(), 0
    t0 = time.time()
    fn(dur)
    time.sleep(3)  # settle
    post = counters()
    d = {k: post[k] - pre[k] for k in pre}
    print(f"{name:28} ing={d['ing']:>9,} promo={d['promo']:>8,} blk={d['blocks']:>4} "
          f"cold={d['cold']:>6} shed={d['shed']:>4}")
    return d

# ── A1 LoDoS: pulses of 40 events every 4.0s, sub-threshold rate per IP ──────
# Kuzmanovic & Knightly: burst ~RTT-scale, period tuned so average rate is
# an order below detection thresholds. 40 ev/4s = 10 ev/s aggregate, 1 ev/s/IP.
def a1(dur):
    t0 = time.time()
    while time.time() - t0 < dur:
        evs = [{"ip": f"198.62.10.{1 + (int(time.time()) % 200)}", "bytes": 1200,
                "status_code": 200, "proto_fp": 0x1000} for _ in range(40)]
        batch(evs)
        time.sleep(4.0)

# ── A2 shrew: synchronized 200-event bursts, period 1.0s, same 10 IPs ────────
def a2(dur):
    t0 = time.time()
    while time.time() - t0 < dur:
        evs = [{"ip": f"198.62.11.{1 + (j % 10)}", "bytes": 60,
                "status_code": 200, "proto_fp": 0x1000}
               for j in range(200)]
        batch(evs)
        time.sleep(1.0)

# ── A3 HTTP/2 Rapid Reset telemetry: high request count, reset-dominant mix ──
def a3(dur):
    t0 = time.time()
    n = 0
    while time.time() - t0 < dur:
        evs = [{"ip": f"198.62.12.{1 + (n % 50)}", "bytes": 0,
                "status_code": 400 if (j % 5) else 200,   # reset-ish mix
                "proto_fp": 0x2000}
               for j in range(400)]
        batch(evs); n += 1
        time.sleep(0.05)

# ── A4 reflection amplification: tiny request, huge response bytes ───────────
def a4(dur):
    t0 = time.time()
    n = 0
    while time.time() - t0 < dur:
        evs = [{"ip": f"198.62.13.{1 + (n % 30)}", "bytes": 51000,   # memcached 51x
                "status_code": 200, "proto_fp": 0x3000}
               for _ in range(100)]
        batch(evs); n += 1
        time.sleep(0.1)

# ── A5 cache-busting churn: unique byte/status jitter, wide fp spread ───────
def a5(dur):
    t0 = time.time()
    n = 0
    while time.time() - t0 < dur:
        evs = [{"ip": f"198.62.14.{1 + (n % 40)}", "bytes": 700 + (n * 7) % 500,
                "status_code": 200, "proto_fp": 0x1000 + ((n * 13) % 0xF00)}
               for _ in range(150)]
        batch(evs); n += 1
        time.sleep(0.08)

# ── A6 discrimination: legit flash crowd (spread, 2xx, smooth) + spike attack
def a6(dur):
    t0 = time.time()
    n = 0
    while time.time() - t0 < dur:
        # legit: 300 smooth events across 200 IPs, 2xx, small variance
        legit = [{"ip": f"198.62.15.{1 + (n % 200)}", "bytes": 800,
                  "status_code": 200, "proto_fp": 0x1000} for _ in range(300)]
        # attack: 60 hot IPs hammering 4xx
        atk = [{"ip": f"198.62.16.{1 + (j % 60)}", "bytes": 900,
                "status_code": 404, "proto_fp": 0x1000}
               for j in range(120)]
        batch(legit + atk); n += 1
        time.sleep(0.1)

# ── A7 REAL LoDoS per Kuzmanovic&Knightly numbers: 400-ev burst (~peak 800
# eps instantaneous) every 450ms, duty ~9%, few IPs, phase sweep per cycle ───
def a7(dur):
    t0 = time.time()
    n = 0
    while time.time() - t0 < dur:
        phase = (n % 9) * 50  # sweep 0..400ms offset across 450ms period
        time.sleep(phase / 1000.0)
        evs = [{"ip": f"198.62.17.{1 + (j % 8)}", "bytes": 1400,
                "status_code": 200, "proto_fp": 0x1000} for j in range(400)]
        batch(evs); n += 1
        time.sleep(0.45 - phase / 1000.0)

# ── A8 distributed LoDoS: 100 bots, 4 ev each per 450ms tick, phases split ──
def a8(dur):
    t0 = time.time()
    n = 0
    while time.time() - t0 < dur:
        evs = [{"ip": f"198.62.18.{1 + (j % 100)}", "bytes": 1400,
                "status_code": 200, "proto_fp": 0x1000}
               for j in range(100)]
        batch(evs); n += 1
        time.sleep(0.45)


if __name__ == "__main__":
    tests = [("A1 LoDoS pulses 10eps agg", a1),
             ("A2 shrew sync 1s bursts", a2),
             ("A3 h2 rapid-reset sim", a3),
             ("A4 memcached amplification", a4),
             ("A5 cache-bust fp churn", a5),
             ("A6 legit+attack mix", a6),
             ("A7 REAL LoDoS phase sweep", a7),
             ("A8 distributed LoDoS 100 bots", a8)]
    only = sys.argv[1] if len(sys.argv) > 1 else None
    for name, fn in tests:
        if only and not name.startswith(only): continue
        delta(name, fn, 25)
    print("wave3 done")
