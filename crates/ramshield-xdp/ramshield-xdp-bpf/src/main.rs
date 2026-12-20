#![no_std]
#![no_main]

// aya-ebpf path for RamShield XDP. Wire-compatible with shipping C main.c.
// Key types: [u64; 2] for both BLOCKLIST and BLOCKLIST6 (matching C's __u64[2]).
// VLAN stripping: up to 4 tags (802.1Q + 802.1ad), fail-open.
// Build: bpf-linker (prebuilt musl at ~/.local/bin/bpf-linker) + cargo build --target bpfel-unknown-none.

use aya_ebpf::bindings::xdp_md;
use aya_ebpf::{
    bindings::xdp_action,
    macros::{map, xdp},
    maps::{lpm_trie::Key, Array, LpmTrie, LruHashMap, PerCpuArray, RingBuf},
    programs::XdpContext,
};
use core::mem;
use network_types::{
    eth::{EthHdr, EtherType},
    ip::{Ipv4Hdr, Ipv6Hdr},
};

// 16-byte key matching C's __u64[2] layout.
// LRU_HASH: kernel auto-evicts coldest entry when full — no E2BIG under botnet flood.
// Key for LPM_CIDR is { prefixlen: u32, addr: [u64; 2] } — one /24 or /128 entry
// replaces 256 flat entries in BLOCKLIST.
#[map]
static BLOCKLIST: LruHashMap<[u64; 2], u64> = LruHashMap::with_max_entries(blocklist_cap_env(), 0);

#[map]
static BLOCKLIST6: LruHashMap<[u64; 2], u64> = LruHashMap::with_max_entries(blocklist_cap_env(), 0);

// TTL value format: absolute expiry ns (CLOCK_MONOTONIC, same clock as
// bpf_ktime_get_ns). u64::MAX = permanent. P0: full u64 — a packed u32
// expiry capped any block at 4.3s, and a 1-byte userspace value made the
// map type-check fail at open (InvalidValueSize) → XDP never blocked.
#[map]
// F-10: u64 absolute expiry ns (CLOCK_MONOTONIC), matching BLOCKLIST.
static BLOCKCIDR: LpmTrie<[u64; 2], u64> = LpmTrie::with_max_entries(102_400, 0);

#[map]
static BLOCKCIDR6: LpmTrie<[u64; 2], u64> = LpmTrie::with_max_entries(102_400, 0);

// RingBuf for kernel→userspace drop events. 64KB default.
// Event: { ip: [u8; 16], ts_ns: u64, action: u8, slot: u8 }
#[map]
static EVENTS: RingBuf = RingBuf::with_byte_size(65536, 0);

// Per-CPU drop counters. One u64 slot per CPU; zero cache-line contention
// under peak flood. Slot index encodes the outcome (see CounterSlot below).
#[map]
static COUNTERS: PerCpuArray<u64> = PerCpuArray::with_max_entries(4, 0);

// Autonomous rate-limit config written by userspace `configure_autonomous`:
// [syn_budget_per_window, udp_budget_per_window, packet_budget_per_window, window_ns].
// Userspace precomputes the per-window packet budgets and the window in ns, so
// the kernel does NO multiply or divide: a u64 overflowing/saturating multiply
// lowers to the 128-bit `__multi3` libcall, which bpf-linker leaves as an
// undefined symbol and aya refuses to load ("error relocating function").
// window_ns == 0 means disabled (also the zero-initialised post-load state).
#[map]
static AUTONOMOUS_CONFIG: Array<[u64; 4]> = Array::with_max_entries(1, 0);

// Per-CPU window state: [window_start_ns, packet_count, syn_count, udp_count].
#[map]
static AUTO_STATE: PerCpuArray<[u64; 4]> = PerCpuArray::with_max_entries(1, 0);

// COUNTERS slot indices. Protocol-aware split so the "did XDP actually drop?"
// question is answerable without any userspace map scanning.
mod counter {
    pub const V4_DROP: u32 = 0;
    pub const V6_DROP: u32 = 1;
    pub const PASS: u32 = 2;
    pub const PARSE_FAIL: u32 = 3;
}

/// Bump a per-CPU counter. PerCpuArray slots are isolated per CPU so a plain
/// read-modify-write is safe; no atomics, no lock.
#[inline(always)]
fn inc_counter(slot: u32) {
    let ptr = COUNTERS.get_ptr_mut(slot);
    if let Some(p) = ptr {
        // SAFETY: `get_ptr_mut` returned a valid pointer to this CPU's slot,
        // and XDP runs non-preemptibly per CPU, so no other writer aliases it.
        unsafe { *p += 1 }
    }
}

/// Autonomous per-CPU PPS rate limiting. `AUTONOMOUS_CONFIG` holds
/// [syn_budget, udp_budget, packet_budget, window_ns] already scaled to a
/// per-window packet count by userspace, so this does compares only - no
/// multiply/divide here keeps the ELF free of the `__multi3` libcall that aya
/// cannot relocate. `window_ns == 0` disables; a zero budget disables that class.
#[inline(always)]
fn autonomous_drop(ctx: &XdpContext, l3_off: usize, is_v6: bool) -> bool {
    // SAFETY: shared Array read of slot 0; userspace writes it out-of-band, so a
    // concurrent write can only yield a stale budget for one packet.
    let cfg = match unsafe { AUTONOMOUS_CONFIG.get(0) } {
        Some(v) => *v,
        None => return false,
    };
    let win_ns = cfg[3];
    if win_ns == 0 || (cfg[0] == 0 && cfg[1] == 0 && cfg[2] == 0) {
        return false;
    }
    // SAFETY: bpf_ktime_get_ns takes no arguments and has no preconditions.
    let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
    let stp = match unsafe { AUTO_STATE.get_ptr_mut(0) } {
        Some(p) => p,
        None => return false,
    };
    // SAFETY: get_ptr_mut returned this CPU's own slot; XDP runs non-preemptibly
    // per CPU, so no other writer aliases it.
    let st = unsafe { &mut *stp };
    if st[0] == 0 || now.saturating_sub(st[0]) >= win_ns {
        st[0] = now;
        st[1] = 0;
        st[2] = 0;
        st[3] = 0;
    }
    st[1] = st[1].saturating_add(1); // every packet
    let (is_syn, is_udp) = classify_l4(ctx, l3_off, is_v6);
    if is_syn {
        st[2] = st[2].saturating_add(1);
    }
    if is_udp {
        st[3] = st[3].saturating_add(1);
    }
    // Compare only. Budget 0 = that class is off.
    let hit = |lim: u64, count: u64| lim != 0 && count > lim;
    hit(cfg[0], st[2]) || hit(cfg[1], st[3]) || hit(cfg[2], st[1])
}

/// L4 classification by header offsets. IPv4 walks IHL so prepended IP options
/// cannot shift the TCP header and evade a SYN-only policy. IPv6 uses the fixed
/// 40-byte header. An unknown next-header, an exhausted extension chain, or a
/// parse failure is reported as neither class: it is charged to the TOTAL
/// budget only and never drops on a parse failure - only on an exceeded budget.
/// (Charging unknown/malformed to the SYN budget is an owner decision, deferred
/// to avoid starving legitimate fragmented flows.)
/// Maximum bytes of IPv6 extension headers permitted after the base header.
const MAX_EXT_CHAIN: usize = 512;

/// A-004: read a 16-bit NETWORK-ORDER field explicitly. A raw little-endian
/// `u16` load turns the wire bytes `00 28` (decimal 40) into 0x2800 (10240),
/// which let Ethernet padding past the datagram be classified as payload.
/// Two byte loads + `from_be_bytes` keep the conversion visible in the source
/// and in the generated BPF instructions.
#[inline(always)]
fn network_u16(ctx: &XdpContext, off: usize) -> Result<u16, ()> {
    // SAFETY: each ptr_at call bounds-checks its single byte before deref.
    let hi = ptr_at::<u8>(ctx, off)?;
    let lo = ptr_at::<u8>(ctx, off + 1)?;
    Ok(u16::from_be_bytes([unsafe { *hi }, unsafe { *lo }]))
}

/// Frame end in bytes from data start: the declared IP length may EXCEED the
/// captured frame (truncated capture); the classifier never reads past the
/// real frame.
#[inline(always)]
fn frame_end(ctx: &XdpContext) -> usize {
    (ctx.data_end() as usize).saturating_sub(ctx.data() as usize)
}

#[inline(always)]
fn classify_l4(ctx: &XdpContext, l3_off: usize, is_v6: bool) -> (bool, bool) {
    // F-025: every L4 byte classified here must lie inside the IP datagram's
    // DECLARED length. Ethernet padding and bytes past the declared payload
    // stay inside data_end, so a short datagram would otherwise have trailing
    // bytes read as TCP flags (SYN budget evasion / false classification).
    let l3_end = if is_v6 {
        let payload_len = match network_u16(ctx, l3_off + 4) {
            Ok(v) => v as usize,
            Err(_) => return (false, false),
        };
        // Clamp to the real frame: a declared length may exceed the capture.
        l3_off.saturating_add(40).saturating_add(payload_len).min(frame_end(ctx))
    } else {
        // IPv4 total_len covers the header; a value below the minimum header
        // is malformed and must not be classified from padding bytes.
        let total_len = match network_u16(ctx, l3_off + 2) {
            Ok(v) => v as usize,
            Err(_) => return (false, false),
        };
        if total_len < 20 {
            return (false, false);
        }
        // Clamp to the real frame (see v6 arm).
        l3_off.saturating_add(total_len).min(frame_end(ctx))
    };
    // Scalar bound: `off + len` must stay within the declared datagram.
    let fits = |off: usize, len: usize| off.saturating_add(len) <= l3_end;

    if is_v6 {
        // Walk the extension-header chain (RFC 8200 §4). Bounded to 8 headers;
        // an unknown next-header or traversal exhaustion is charged to the SYN
        // budget rather than under-counting behind an extension header.
        let mut nh = match ptr_at::<u8>(ctx, l3_off + 6) {
            // SAFETY: ptr_at verified one byte at l3_off+6 is in bounds.
            Ok(p) => unsafe { *p },
            Err(_) => return (false, false),
        };
        // Bounded chain: the verifier must see a finite offset range, or it
        // merges the OOB path into the pointer (`off=-1`).
        // F1: the 512-byte allowance is measured from the end of the IPv6 base
        // header, not from the start of the Ethernet frame, so VLAN depth does
        // not shrink the extension-chain budget. Track bytes-past-base-header
        // as a scalar so `ext_limit` is a compile-time constant the verifier
        // can track; compute the absolute offset fresh each iteration.
        let base = l3_off + 40;
        let mut off_rel = 0usize;    // bytes past the IPv6 base header
        let ext_limit = MAX_EXT_CHAIN; // constant: verifier-friendly
        for _ in 0..8 {
            let off = base + off_rel;
            match nh {
                6 => {
                    // Declared payload must cover the TCP flags byte.
                    if !fits(off, 14) {
                        return (false, false);
                    }
                    return match ptr_at::<u8>(ctx, off + 13) {
                        // SAFETY: ptr_at verified the TCP flags byte is in bounds.
                        Ok(p) => ((unsafe { *p } & 0x02) != 0, false),
                        Err(_) => (false, false),
                    }
                }
                17 => {
                    // Declared payload must cover the UDP header.
                    return if fits(off, 8) {
                        (false, true)
                    } else {
                        (false, false)
                    };
                }
                59 => return (false, false),
                // Fragment header (RFC 8200 §4.5): fixed 8 bytes, and byte+1 is
                // reserved, not a length. A non-first fragment carries no TCP
                // header, so its bytes at the flags position are payload.
                44 => {
                    if !fits(off, 8) {
                        return (false, false);
                    }
                    // Fragment header's own next-header (byte 0) names the
                    // fragmented datagram's protocol even on a non-initial
                    // fragment, so a UDP-only budget cannot be evaded with
                    // fragmentation (RS-CUR-01). One bounds-checked 4-byte
                    // window yields next-header + fragment offset; per-byte
                    // ptr_at calls at this offset lose their provable packet
                    // range (the verifier merges them with the loop's own
                    // next-header load at `base + off_rel`). `[u8; 4]` has
                    // align 1, so the copy is unaligned-safe.
                    let fh = match ptr_at::<[u8; 4]>(ctx, off) {
                        // SAFETY: ptr_at verified all 4 bytes are in bounds.
                        Ok(p) => unsafe { *p },
                        Err(_) => return (false, false),
                    };
                    let frag_nh = fh[0];
                    let offset = (u16::from_be_bytes([fh[2], fh[3]]) >> 3) as usize;
                    if offset != 0 {
                        // Non-initial fragment: no L4 header, and the payload is
                        // never parsed as one. Only the protocol identity is
                        // charged to the UDP budget.
                        return (false, frag_nh == 17);
                    }
                    off_rel = match off_rel.checked_add(8) {
                        Some(v) if v <= ext_limit => v,
                        _ => return (true, false),
                    };
                    // The Fragment header's next-header field (byte 0 of the
                    // header, already read from the checked window above) names
                    // what follows — whether that is the L4 header of an initial
                    // fragment or more extension headers. Reading the byte at
                    // off+8 here would be wrong: for an initial fragment that is
                    // the first byte of the L4 header (a port number), not a
                    // protocol number. No new packet read is needed.
                    nh = frag_nh;
                }
                0 | 43 | 60 | 135 => {
                    if !fits(off, 2) {
                        return (false, false);
                    }
                    let len = match ptr_at::<u8>(ctx, off + 1) {
                        // SAFETY: ptr_at verified the header-length byte is in bounds.
                        Ok(p) => (unsafe { *p }) as usize,
                        Err(_) => return (false, false),
                    };
                    off_rel = match off_rel.checked_add((len + 1) * 8) {
                        Some(v) if v <= ext_limit => v,
                        _ => return (true, false),
                    };
                    if !fits(base + off_rel, 1) {
                        return (false, false);
                    }
                    nh = match ptr_at::<u8>(ctx, base + off_rel) {
                        // SAFETY: ptr_at verified the next-header byte is in bounds.
                        Ok(p) => unsafe { *p },
                        Err(_) => return (false, false),
                    };
                }
                51 => {
                    if !fits(off, 2) {
                        return (false, false);
                    }
                    // AH: the length field is in 32-bit units minus 2 (RFC 4302),
                    // so the header is (len + 2) * 4 bytes, not (len + 1) * 8.
                    let len = match ptr_at::<u8>(ctx, off + 1) {
                        // SAFETY: ptr_at verified the header-length byte is in bounds.
                        Ok(p) => (unsafe { *p }) as usize,
                        Err(_) => return (false, false),
                    };
                    off_rel = match off_rel.checked_add((len + 2) * 4) {
                        Some(v) if v <= ext_limit => v,
                        _ => return (true, false),
                    };
                    if !fits(base + off_rel, 1) {
                        return (false, false);
                    }
                    nh = match ptr_at::<u8>(ctx, base + off_rel) {
                        // SAFETY: ptr_at verified the next-header byte is in bounds.
                        Ok(p) => unsafe { *p },
                        Err(_) => return (false, false),
                    };
                }
                // Unknown next-header (e.g. ESP) or an exhausted 8-header
                // chain: the L4 class is unknowable, so charge the SYN budget
                // rather than returning "neither" — a SYN-only policy with no
                // packet budget would otherwise be bypassable behind a long
                // extension chain. `hit()` ignores the SYN budget when it is 0.
                _ => return (true, false),
            }
        }
        return (true, false);
    }

    // IPv4: only the first fragment carries the L4 header. A non-zero fragment
    // offset means the flags byte is payload, not TCP flags.
    let frag_hi = match ptr_at::<u8>(ctx, l3_off + 6) {
        // SAFETY: ptr_at verified one byte at l3_off+6 is in bounds.
        Ok(p) => unsafe { *p },
        Err(_) => return (false, false),
    };
    let frag_lo = match ptr_at::<u8>(ctx, l3_off + 7) {
        // SAFETY: ptr_at verified one byte at l3_off+7 is in bounds.
        Ok(p) => unsafe { *p },
        Err(_) => return (false, false),
    };
    if (((frag_hi & 0x1F) as usize) << 8 | frag_lo as usize) != 0 {
        // Non-initial fragment: no L4 header here, but the IPv4 protocol field
        // still names the fragmented datagram's protocol. Charge UDP there so a
        // UDP-only budget cannot be evaded with fragmentation (RS-CUR-01).
        // Never read the payload as a transport header.
        return match ptr_at::<u8>(ctx, l3_off + 9) {
            // SAFETY: ptr_at verified the protocol byte is in bounds.
            Ok(p) => (false, (unsafe { *p }) == 17),
            Err(_) => (false, false),
        };
    }
    // IPv4 first byte: version(4) | IHL(4) words; 20..=60 byte header.
    let b = match ptr_at::<u8>(ctx, l3_off) {
        // SAFETY: ptr_at verified one byte at l3_off is in bounds.
        Ok(p) => unsafe { *p },
        Err(_) => return (false, false),
    };
    let ihl = ((b & 0x0F) as usize) << 2;
    if !(20..=60).contains(&ihl) || !fits(l3_off, ihl) {
        return (false, false);
    }
    let l4proto = match ptr_at::<u8>(ctx, l3_off + 9) {
        // SAFETY: ptr_at verified one byte at l3_off+9 is in bounds.
        Ok(p) => unsafe { *p },
        Err(_) => return (false, false),
    };
    match l4proto {
        6 => {
            // Declared payload must cover L4 header + TCP flags byte.
            if !fits(l3_off + ihl, 14) {
                return (false, false);
            }
            match ptr_at::<u8>(ctx, l3_off + ihl + 13) {
                // SAFETY: ptr_at verified the TCP flags byte is in bounds.
                Ok(p) => ((unsafe { *p } & 0x02) != 0, false),
                Err(_) => (false, false),
            }
        }
        17 => {
            // F-009 (review): the declared payload must cover the UDP header —
            // total_len == ihl means there is no UDP header, and absent
            // header bytes must not be charged to the UDP budget.
            // Non-initial fragments never reach this arm.
            if !fits(l3_off + ihl, 8) {
                return (false, false);
            }
            (false, true)
        }
        _ => (false, false),
    }
}

fn emit_drop_event(slot: u32, ip: &[u8; 16]) {
    // SAFETY: bpf_ktime_get_ns takes no arguments and has no preconditions.
    let ts = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
    // F-05: bound ringbuf pressure under flood — sample every 64th drop per CPU.
    // The drop counter was just incremented by the caller on this CPU (per-CPU
    // array, no cross-CPU contention), so its value is a stable ticket.
    // ponytail: counter-based sampling; upgrade to a dedicated ticket counter
    // if emit sites ever diverge from drop-counter increments.
    if let Some(p) = COUNTERS.get_ptr(slot) {
        // SAFETY: get_ptr returned a valid pointer to this CPU's slot; XDP
        // runs non-preemptibly per CPU, so no other writer aliases it here.
        if unsafe { *p } & 0x3F != 0 {
            return;
        }
    }
    let mut buf = [0u8; 26];
    buf[0..16].copy_from_slice(ip);
    buf[16..24].copy_from_slice(&ts.to_ne_bytes());
    buf[24] = 0;
    buf[25] = (slot & 0xFF) as u8;
    let _ = EVENTS.output(&buf, 0);
}

// Wire-format VLAN ethertypes (native/LE representation of the on-wire values).
const ETH_P_8021Q: u16 = 0x8100_u16.to_be();
const ETH_P_8021AD: u16 = 0x88a8_u16.to_be();

#[inline(always)]
const fn blocklist_cap_env() -> u32 {
    match option_env!("BLOCKLIST_CAP") {
        Some(s) => {
            let bytes = s.as_bytes();
            let mut v: u32 = 0;
            let mut i = 0;
            while i < bytes.len() {
                let c = bytes[i];
                if c < b'0' || c > b'9' {
                    return 102_400;
                }
                v = v.saturating_mul(10).saturating_add((c - b'0') as u32);
                i += 1;
            }
            if v == 0 {
                102_400
            } else {
                v
            }
        }
        None => 102_400,
    }
}

#[inline(always)]
fn ptr_at<T>(ctx: &XdpContext, offset: usize) -> Result<*const T, ()> {
    let start = ctx.data();
    let end = ctx.data_end();
    let len = mem::size_of::<T>();
    // Checked: offset+len are attacker-bounded today, but a future caller with
    // a wide offset must fail closed, not wrap (RS-A8-03).
    if start.checked_add(offset).and_then(|p| p.checked_add(len)).map_or(true, |p| p > end) {
        return Err(());
    }
    Ok((start + offset) as *const T)
}

#[xdp]
pub fn ramshield_xdp(ctx: XdpContext) -> u32 {
    match try_ramshield_xdp(ctx) {
        Ok(action) => action,
        Err(()) => {
            inc_counter(counter::PARSE_FAIL);
            xdp_action::XDP_PASS
        }
    }
}

fn try_ramshield_xdp(ctx: XdpContext) -> Result<u32, ()> {
    let eth: *const EthHdr = ptr_at(&ctx, 0)?;
    // SAFETY: `ptr_at` verified the full EthHdr lies within packet bounds.
    let mut proto = unsafe { (*eth).ether_type } as u16;
    let mut l3_off = EthHdr::LEN;

    // Strip up to 4 VLAN tags (802.1Q / 802.1ad), matching C's loop.
    for _ in 0..4 {
        if proto != ETH_P_8021Q && proto != ETH_P_8021AD {
            break;
        }
        // ponytail: validate the VLAN header through packet-relative bounds;
        // comparing an integer offset directly with data_end lets the BPF
        // verifier lose the packet range and rejects the subsequent read.
        let vlan: *const [u8; 4] = ptr_at(&ctx, l3_off)?;
        // SAFETY: `ptr_at` verified all 4 VLAN header bytes are in bounds;
        // bytes 2..4 (the inner ethertype) are read unaligned.
        proto = unsafe { core::ptr::read_unaligned((vlan as *const u8).add(2) as *const u16) };
        l3_off += 4;
    }

    // Autonomous per-CPU rate limiting: drop floods before the blocklist lookup.
    // Budgets are precomputed by userspace; the kernel only compares counters.
    let is_v6 = proto == EtherType::Ipv6 as u16;
    if (is_v6 || proto == EtherType::Ipv4 as u16) && autonomous_drop(&ctx, l3_off, is_v6) {
        let slot = if is_v6 {
            counter::V6_DROP
        } else {
            counter::V4_DROP
        };
        inc_counter(slot);
        return Ok(xdp_action::XDP_DROP);
    }

    if proto == EtherType::Ipv6 as u16 {
        let ip6: *const Ipv6Hdr = ptr_at(&ctx, l3_off)?;
        let mut key = [0u64; 2];
        let mut key_bytes = [0u8; 16];
        // SAFETY: `ptr_at` verified the full Ipv6Hdr is in bounds, so its
        // 16-byte src_addr is readable; `key` and `key_bytes` are distinct
        // 16-byte locals, so the copies cannot overlap or overflow.
        unsafe {
            core::ptr::copy_nonoverlapping(
                (*ip6).src_addr.as_ptr(),
                key.as_mut_ptr() as *mut u8,
                16,
            );
            key_bytes.copy_from_slice(core::slice::from_raw_parts(
                (*ip6).src_addr.as_ptr(),
                16,
            ));
        }
        // Canonicalize IPv4-mapped IPv6 (::ffff:a.b.c.d) to the v4 maps, matching
        // userspace `canonical_ip` (xdp.rs). Without this a v4 block writes the
        // 4-byte BLOCKLIST key while a v4-mapped packet arrives as an
        // ethertype-0x86dd frame, looks up BLOCKLIST6, and misses — a bypass.
        if key_bytes[0..10] == [0u8; 10] && key_bytes[10] == 0xff && key_bytes[11] == 0xff {
            let mut k4 = [0u64; 2];
            let mut ipb4 = [0u8; 16];
            // SAFETY: key_bytes is a 16-byte local; bytes 12..16 are in bounds
            // and k4 is a distinct 16-byte local — the copies cannot overlap.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    key_bytes.as_ptr().add(12),
                    k4.as_mut_ptr() as *mut u8,
                    4,
                );
            }
            ipb4[0..4].copy_from_slice(&key_bytes[12..16]);
            // SAFETY: plain u64 read once; a concurrent update yields stale expiry.
            if let Some(v) = unsafe { BLOCKLIST.get(&k4) } {
                let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
                if now < *v {
                    inc_counter(counter::V4_DROP);
                    emit_drop_event(counter::V4_DROP, &ipb4);
                    return Ok(xdp_action::XDP_DROP);
                }
            }
            if let Some(expiry) = BLOCKCIDR.get(&Key::new(32, k4)) {
                let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
                if now < *expiry {
                    inc_counter(counter::V4_DROP);
                    emit_drop_event(counter::V4_DROP, &ipb4);
                    return Ok(xdp_action::XDP_DROP);
                }
            }
        }
        // SAFETY: the returned value is a plain u64 read once, immediately;
        // a concurrent userspace update can only yield a stale expiry.
        if let Some(v) = unsafe { BLOCKLIST6.get(&key) } {
            // SAFETY: bpf_ktime_get_ns takes no arguments and has no preconditions.
            let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
            if now < *v {
                inc_counter(counter::V6_DROP);
                emit_drop_event(counter::V6_DROP, &key_bytes);
                return Ok(xdp_action::XDP_DROP);
            }
        }
        // CIDR fallback: LPM_TRIE — one /64 entry replaces 256 flat entries in BLOCKLIST6
        if let Some(expiry) = BLOCKCIDR6.get(&Key::new(128, key)) {
            // SAFETY: bpf_ktime_get_ns takes no arguments, has no preconditions.
            let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
            if now < *expiry {
                inc_counter(counter::V6_DROP);
                emit_drop_event(counter::V6_DROP, &key_bytes);
                return Ok(xdp_action::XDP_DROP);
            }
        }
        inc_counter(counter::PASS);
        return Ok(xdp_action::XDP_PASS);
    }

    if proto != EtherType::Ipv4 as u16 {
        inc_counter(counter::PASS);
        return Ok(xdp_action::XDP_PASS);
    }

    let ip: *const Ipv4Hdr = ptr_at(&ctx, l3_off)?;
    // Zero-conversion raw byte copy: wire octets → key memory directly.
    // No from_be_bytes / from_ne_bytes / integer casts — eliminates
    // the endianness inversion that made every v4 lookup miss on LE.
    // SAFETY: `ptr_at` verified the full Ipv4Hdr is in bounds.
    let src_bytes = unsafe { (*ip).src_addr }; // [u8; 4] raw wire order
    let mut key = [0u64; 2];
    // SAFETY: copies 4 bytes from a local array into the 16-byte local
    // `key`; both are valid and non-overlapping.
    unsafe {
        core::ptr::copy_nonoverlapping(
            src_bytes.as_ptr(),
            key.as_mut_ptr() as *mut u8,
            4,
        );
    }
    let mut ipb = [0u8; 16];
    ipb[0..4].copy_from_slice(&src_bytes);
    // SAFETY: the returned value is a plain u64 read once, immediately;
    // a concurrent userspace update can only yield a stale expiry.
    if let Some(v) = unsafe { BLOCKLIST.get(&key) } {
        // SAFETY: bpf_ktime_get_ns takes no arguments and has no preconditions.
        let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
        if now < *v {
            inc_counter(counter::V4_DROP);
            emit_drop_event(counter::V4_DROP, &ipb);
            return Ok(xdp_action::XDP_DROP);
        }
    }
    // CIDR fallback: LPM_TRIE — one /24 entry replaces 256 flat entries in BLOCKLIST
    if let Some(expiry) = BLOCKCIDR.get(&Key::new(32, key)) {
        // SAFETY: bpf_ktime_get_ns takes no arguments, has no preconditions.
        let now = unsafe { aya_ebpf::helpers::bpf_ktime_get_ns() };
        if now < *expiry {
            inc_counter(counter::V4_DROP);
            emit_drop_event(counter::V4_DROP, &ipb);
            return Ok(xdp_action::XDP_DROP);
        }
    }
    inc_counter(counter::PASS);
    Ok(xdp_action::XDP_PASS)
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(no_mangle)]
static LICENSE: [u8; 4] = *b"GPL\0";

// silence unused import of xdp_md on some aya versions
const _: Option<&xdp_md> = None;
