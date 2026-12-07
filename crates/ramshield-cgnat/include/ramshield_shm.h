#ifndef RAMSHIELD_SHM_H
#define RAMSHIELD_SHM_H

#include <stdint.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <stddef.h>

#define RAMSHIELD_SHM_TABLE_CAPACITY 262144
#define RAMSHIELD_SHM_PROBE_LIMIT 4
#define RAMSHIELD_FLAG_SHARED_INFRA 0x01

/* Bijective 64-bit finalizer over the full (network, prefix_len) identity. */
static inline uint64_t
ramshield_subnet_key(uint32_t network, uint8_t prefix_len)
{
    uint64_t h = ((uint64_t)network << 32) | (uint64_t)prefix_len;
    h ^= h >> 30;
    h *= UINT64_C(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h *= UINT64_C(0x94d049bb133111eb);
    h ^= h >> 31;
    return h;
}

/* Same as ramshield_subnet_key but operates on a full 64-bit prefix
 * extracted from the upper 64 bits of an IPv6 /64 network address. This
 * matches the Rust `shm_subnet_key` implementation for IPv6 probes. */
static inline uint64_t
ramshield_ipv6_subnet_key(uint64_t prefix_hi)
{
    uint64_t h = prefix_hi;
    h ^= h >> 30;
    h *= UINT64_C(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h *= UINT64_C(0x94d049bb133111eb);
    h ^= h >> 31;
    /* Match Rust: key 0 is the empty-slot sentinel, never a valid probe. */
    if (h == 0) {
        h = 1;
    }
    return h;
}

static inline uint64_t
ramshield_ipv4_subnet_key(uint32_t client_ip, uint8_t prefix_len)
{
    if (prefix_len > 32 || prefix_len == 0) {
        /* A prefix this table cannot represent. A /0 masks to network 0,
         * which yields the reserved key 0 (the empty-slot sentinel); an
         * out-of-range prefix is rejected outright. Do not use the result
         * of this helper as a key for an unrepresentable prefix -- use
         * ramshield_shm_read_ipv4_ex, which reports it as INVALID. */
        return 0;
    }
    uint32_t mask = prefix_len == 0 ? 0 : 0xffffffffU << (32 - prefix_len);
    return ramshield_subnet_key(client_ip & mask, prefix_len);
}


/* Must match Rust ShmRuleEntry byte-for-byte. */
typedef struct __attribute__((aligned(64))) {
    _Atomic uint32_t seq;           /* odd = writer active, even = stable */
    _Atomic uint64_t client_hash;   /* offset 8  (4 bytes padding after seq) */
    _Atomic uint64_t expires_at_ms; /* offset 16 */
    /* Two naturally aligned atomic words replace the former byte array:
     * a 16-byte memcpy under a seqlock is a torn-read/UB hazard for a
     * non-atomic object while a writer runs (C11 data race). */
    _Atomic uint64_t challenge_seed_lo; /* offset 24 */
    _Atomic uint64_t challenge_seed_hi; /* offset 32 */
    _Atomic uint16_t max_rps;       /* offset 40 */
    _Atomic uint8_t  tier;          /* offset 42 */
    _Atomic uint8_t  flags;         /* offset 43 */
    /* F-INV-010: canonical rule identity. identity_meta bits:
     *   [0..8) family (0 = legacy/no identity, 4 = IPv4, 6 = IPv6)
     *   [8..16) prefix_len
     *   [16..32) reserved (must be 0)
     * identity_net_hi/lo hold the canonical network as a 128-bit big-endian
     * value (hi = upper 64, lo = lower 64). For IPv4 the network is in lo and
     * hi is 0. A rule matches only when hash AND identity match. */
    _Atomic uint32_t identity_meta; /* offset 44 */
    _Atomic uint64_t identity_net_hi; /* offset 48 */
    _Atomic uint64_t identity_net_lo; /* offset 56 */
} RamshieldShmRuleEntry;

_Static_assert(_Alignof(RamshieldShmRuleEntry) == 64,
               "RamshieldShmRuleEntry ABI alignment must remain 64 bytes");
_Static_assert(sizeof(RamshieldShmRuleEntry) == 64,
               "RamshieldShmRuleEntry ABI must remain exactly 64 bytes");
_Static_assert(offsetof(RamshieldShmRuleEntry, seq) == 0, "seq offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, client_hash) == 8, "client_hash offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, expires_at_ms) == 16, "expires_at_ms offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, challenge_seed_lo) == 24, "challenge_seed_lo offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, challenge_seed_hi) == 32, "challenge_seed_hi offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, max_rps) == 40, "max_rps offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, tier) == 42, "tier offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, flags) == 43, "flags offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, identity_meta) == 44, "identity_meta offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, identity_net_hi) == 48, "identity_net_hi offset changed");
_Static_assert(offsetof(RamshieldShmRuleEntry, identity_net_lo) == 56, "identity_net_lo offset changed");

typedef struct {
    uint64_t client_hash;
    uint64_t expires_at_ms;
    uint16_t max_rps;
    uint8_t  tier;
    uint8_t  flags;
    uint8_t  challenge_seed[16];
} RamshieldShmRuleSnapshot;

#define RAMSHIELD_TIER_ALLOW       0u
#define RAMSHIELD_TIER_CHALLENGE   1u /* 429 + JS/PoW */
#define RAMSHIELD_TIER_XDP_DROP    2u
#define RAMSHIELD_TIER_BLOCK       3u

/*
 * Result of a rule lookup.
 *
 * FOUND     - a coherent, live rule was copied into `out`.
 * MISS      - the lookup completed coherently and no live rule matched.
 * CONTENDED - the lookup could not obtain a coherent snapshot within the
 *              bounded retry budget. This is NOT a miss: the rule may well
 *              be present in the slot that could not be read. A caller that
 *              treats CONTENDED as a miss fails OPEN, which for a mitigation
 *              table means a challenge or a block is skipped.
 *
 *              The response is deployment-specific -- retry the lookup, or
 *              apply the policy that applies to a client with no known rule.
 *              What is always wrong is treating it as a coherent miss.
 * INVALID   - the input was rejected before any lookup was performed: a
 *              prefix length that is out of range, or one that the table
 *              cannot represent (a /0 prefix hashes to the reserved empty
 *              key), or the reserved key itself. No slot was read.
 *
 * Always compare the result against the named constants. A truthiness test
 * is wrong: RAMSHIELD_SHM_FOUND is zero, so `if (result)` reads as failure
 * for a successful lookup.
 */
typedef enum {
    RAMSHIELD_SHM_FOUND = 0,
    RAMSHIELD_SHM_MISS = 1,
    RAMSHIELD_SHM_CONTENDED = 2,
    RAMSHIELD_SHM_INVALID = 3
} RamshieldShmLookup;

/* The result values are part of the published contract: an out-of-repo
 * consumer may compare them, store them, or persist them. Pin the values so
 * that a reordering cannot silently change their meaning.
 *
 * The underlying type of an enum is implementation-defined. A consumer that
 * keeps a result beyond the call -- in a struct, on disk, or across a
 * process boundary -- should store it as an int, not as the enum type. */
_Static_assert(RAMSHIELD_SHM_FOUND == 0,
               "the FOUND value is part of the published contract");
_Static_assert(RAMSHIELD_SHM_MISS == 1,
               "the MISS value is part of the published contract");
_Static_assert(RAMSHIELD_SHM_CONTENDED == 2,
               "the CONTENDED value is part of the published contract");
_Static_assert(RAMSHIELD_SHM_INVALID == 3,
               "the INVALID value is part of the published contract");

/* Forward decl: identity-aware reader defined below. */
static inline RamshieldShmLookup
ramshield_shm_read_ex_identity(const RamshieldShmRuleEntry *table,
                               uint64_t hash,
                               uint64_t now_ms,
                               RamshieldShmRuleSnapshot *out,
                               uint32_t family,
                               uint8_t prefix_len,
                               uint64_t net_hi,
                               uint64_t net_lo);

/*
 * Read a coherent rule snapshot. The caller must use the copied snapshot,
 * never retain a pointer into the mmap: a writer may begin immediately after
 * this function returns.
 *
 * `out` is written only on RAMSHIELD_SHM_FOUND. A lookup that does not
 * find a rule leaves it untouched, so a caller that reuses one snapshot
 * across lookups cannot read a previous rule as this lookup's result.
 *
 * This is the explicit-result form. Use it when a contended read must not be
 * mistaken for an absent rule.
 */
static inline RamshieldShmLookup
ramshield_shm_read_ex(const RamshieldShmRuleEntry *table,
                      uint64_t hash,
                      uint64_t now_ms,
                      RamshieldShmRuleSnapshot *out)
{
    /* Key 0 is the reserved empty-slot sentinel. A slot whose client_hash is
     * 0 is empty, so a lookup for key 0 could never find a rule and could
     * never prove one absent either. Reject it rather than report a miss
     * for a key that cannot exist.
     *
     * The slot-key mixer is bijective, so key 0 occurs only for the
     * (network=0, prefix_len=0) identity. The publisher refuses it. */
    if (table == NULL || hash == 0) {
        return RAMSHIELD_SHM_INVALID;
    }
    /* Legacy path: no identity to compare, so only the hash is matched.
     * Prefer ramshield_shm_read_ipv4_ex (and the identity-aware IPv6
     * equivalent) which binds the lookup to a canonical prefix. */
    return ramshield_shm_read_ex_identity(
        table, hash, now_ms, out, /*family=*/0, /*prefix_len=*/0,
        /*net_hi=*/0, /*net_lo=*/0);
}

/* Canonical identity comparison. Legacy slots (meta==0) match any lookup for
 * the same hash so old tables remain readable; a keyed lookup (want_meta!=0)
 * never matches a different keyed identity. */
static inline bool
ramshield_identity_matches(uint32_t slot_meta,
                           uint64_t slot_net_hi,
                           uint64_t slot_net_lo,
                           uint32_t want_meta,
                           uint64_t want_net_hi,
                           uint64_t want_net_lo)
{
    if (want_meta == 0 || slot_meta == 0) {
        return true; /* legacy or unkeyed: hash-only */
    }
    return slot_meta == want_meta &&
           slot_net_hi == want_net_hi &&
           slot_net_lo == want_net_lo;
}

static inline RamshieldShmLookup
ramshield_shm_read_ex_identity(const RamshieldShmRuleEntry *table,
                               uint64_t hash,
                               uint64_t now_ms,
                               RamshieldShmRuleSnapshot *out,
                               uint32_t family,
                               uint8_t prefix_len,
                               uint64_t net_hi,
                               uint64_t net_lo)
{
    if (table == NULL || hash == 0) {
        return RAMSHIELD_SHM_INVALID;
    }
    uint32_t want_meta = family == 0 ? 0u
                                     : ((uint32_t)family | ((uint32_t)prefix_len << 8));
    uint32_t primary = (uint32_t)(hash & (RAMSHIELD_SHM_TABLE_CAPACITY - 1));
    bool contended = false;

    for (unsigned probe = 0; probe < RAMSHIELD_SHM_PROBE_LIMIT; ++probe) {
        const RamshieldShmRuleEntry *entry =
            &table[(primary + probe) & (RAMSHIELD_SHM_TABLE_CAPACITY - 1)];
        /* Did this slot yield an authoritative snapshot? A slot that was
         * read coherently is known; a slot whose retry budget ran out is
         * not, and it may hold the rule we are looking for. */
        bool coherent = false;

        for (unsigned attempt = 0; attempt < 64; ++attempt) {
            uint32_t before = atomic_load_explicit(&entry->seq, memory_order_acquire);
            if (before & 1u) continue;

            uint64_t client_hash = atomic_load_explicit(&entry->client_hash, memory_order_relaxed);
            uint64_t expires_at_ms = atomic_load_explicit(&entry->expires_at_ms, memory_order_relaxed);
            uint16_t max_rps = atomic_load_explicit(&entry->max_rps, memory_order_relaxed);
            uint8_t tier = atomic_load_explicit(&entry->tier, memory_order_relaxed);
            uint8_t flags = atomic_load_explicit(&entry->flags, memory_order_relaxed);
            /* Atomic loads, not a byte copy: the seed is two 64-bit words so
             * a reader never observes a mix of two writer generations. */
            uint64_t challenge_seed_lo = atomic_load_explicit(&entry->challenge_seed_lo, memory_order_relaxed);
            uint64_t challenge_seed_hi = atomic_load_explicit(&entry->challenge_seed_hi, memory_order_relaxed);
            uint32_t identity_meta = atomic_load_explicit(&entry->identity_meta, memory_order_relaxed);
            uint64_t identity_net_hi = atomic_load_explicit(&entry->identity_net_hi, memory_order_relaxed);
            uint64_t identity_net_lo = atomic_load_explicit(&entry->identity_net_lo, memory_order_relaxed);

            atomic_thread_fence(memory_order_acquire);
            uint32_t after = atomic_load_explicit(&entry->seq, memory_order_acquire);
            if (before != after || (after & 1u)) continue;

            coherent = true;
            if (client_hash == hash && expires_at_ms > now_ms &&
                ramshield_identity_matches(identity_meta, identity_net_hi, identity_net_lo,
                                           want_meta, net_hi, net_lo)) {
                if (out != NULL) {
                    out->client_hash = client_hash;
                    out->expires_at_ms = expires_at_ms;
                    out->max_rps = max_rps;
                    out->tier = tier;
                    out->flags = flags;
                    for (unsigned i = 0; i < 8; ++i)
                        out->challenge_seed[i]     = (uint8_t)(challenge_seed_lo >> (8 * i));
                    for (unsigned i = 0; i < 8; ++i)
                        out->challenge_seed[8 + i] = (uint8_t)(challenge_seed_hi >> (8 * i));
                }
                return RAMSHIELD_SHM_FOUND;
            }

            // The slot was read coherently and holds no live rule for this
            // key: it is either empty, or it holds a different key, or it
            // holds an expired rule. Advance the probe.
            //
            // The probe continues past an empty slot even though the writer
            // places a rule in the FIRST free candidate, and therefore never
            // behind one. ramshield_shm_clear_slot() can empty a slot that
            // has a live rule behind it in the same window, so stopping at
            // the first empty slot would turn that rule into a miss.
            //
            // Expired entries are skipped because an older rule may have
            // expired while a later live collision remains in the bounded
            // probe window.
            break;
        }
        /* The retry budget for this slot was exhausted: a writer held it, or
         * the sequence changed on every attempt. The slot may hold the rule
         * we are looking for, so this is contention, not an absence. A slot
         * that WAS read coherently -- even if it held a different key, or an
         * expired rule -- is known, and does not make the result uncertain. */
        if (!coherent) {
            contended = true;
        }
    }
    return contended ? RAMSHIELD_SHM_CONTENDED : RAMSHIELD_SHM_MISS;
}

/*
 * Compatibility wrapper. A lookup that could not be completed coherently is
 * still reported as "not found", as it always was.
 *
 * The observable behaviour changes in two cases, and both are cases the
 * old code got wrong:
 *
 *   - an invalid prefix (0, or above 32) is no longer looked up as the
 *     reserved key 0, so it can no longer find a rule stored under that
 *     key; and
 *   - a lookup for the reserved key 0 itself no longer finds a rule. The
 *     old reader matched client_hash == hash with hash == 0, so it could
 *     report a rule stored under the reserved key.
 *
 * The whole probe window is scanned, exactly as before this change. The
 * previous comment here said "empty terminates the probe", which did not
 * describe the code: its break ended the inner retry loop, and the probe
 * continued to the next slot.
 *
 * New code should call ramshield_shm_read_ex and handle CONTENDED
 * explicitly; a proxy that treats a contended read as "no rule" skips the
 * challenge or block that rule exists to impose.
 */
static inline bool
ramshield_shm_read(const RamshieldShmRuleEntry *table,
                   uint64_t hash,
                   uint64_t now_ms,
                   RamshieldShmRuleSnapshot *out)
{
    return ramshield_shm_read_ex(table, hash, now_ms, out) == RAMSHIELD_SHM_FOUND;
}

/*
 * IPv4 lookup with an explicit result, identity-aware per F-INV-010.
 *
 * A prefix length the table cannot represent is a policy error, not a
 * lookup: it must not be routed into the table as key 0, which is the
 * empty-slot sentinel and would degenerate into a silent miss.
 *
 * The lookup is identity-aware: net_lo identifies the canonical IPv4 network
 * address, and family=4 prevents a legacy or IPv6 keyed lookup from matching.
 */
 static inline RamshieldShmLookup
 ramshield_shm_read_ipv4_ex(const RamshieldShmRuleEntry *table,
                            uint32_t client_ip,
                            uint8_t prefix_len,
                            uint64_t now_ms,
                            RamshieldShmRuleSnapshot *out)
 {
    /* Reject before the lookup, not during it.
    *
    * prefix_len == 0 is rejected because a /0 prefix masks to network 0,
    * which hashes to key 0 -- and key 0 is the reserved empty-slot
    * sentinel. A rule for a /0 prefix could be published but never found,
    * so the lookup must say the input is not representable rather than
    * return a silent miss.
    *
    * prefix_len > 32 is not an IPv4 prefix at all. */
    if (prefix_len == 0 || prefix_len > 32) {
        return RAMSHIELD_SHM_INVALID;
    }
    /* Mask client_ip to the canonical network address for the given prefix
     * length, so that identity comparison uses the network base rather than
     * the raw client IP (which may have non-zero host bits). */
    uint64_t net_lo = prefix_len == 32
        ? (uint64_t)client_ip
        : (uint64_t)(client_ip & ~((1u << (32 - prefix_len)) - 1));
    uint64_t hash = ramshield_ipv4_subnet_key(client_ip, prefix_len);
    return ramshield_shm_read_ex_identity(
        table, hash, now_ms, out,
        /*family=*/4,              /* IPv4 family tag */
        /*prefix_len=*/prefix_len,
        /*net_hi=*/0,              /* upper 64 bits zero for IPv4 */
        net_lo);                    /* lower 32 bits = network address */
 }

/* Compatibility wrapper: see ramshield_shm_read. */
static inline bool
ramshield_shm_read_ipv4(const RamshieldShmRuleEntry *table,
                        uint32_t client_ip,
                        uint8_t prefix_len,
                        uint64_t now_ms,
                        RamshieldShmRuleSnapshot *out)
{
    return ramshield_shm_read_ipv4_ex(table, client_ip, prefix_len, now_ms, out)
           == RAMSHIELD_SHM_FOUND;
}

/* IPv6 lookup with an explicit result, identity-aware per F-INV-010.
 *
 * `prefix` is the 128-bit IPv6 network address to look up, split as the
 * upper and lower 64-bit halves (`net_hi`, `net_lo`). The family tag (6)
 * and prefix length are carried in identity_meta, so a lookup never matches
 * a rule with a different canonical prefix or a different address family,
 * even when the 64-bit probe hash collides.
 *
 * A prefix length the table cannot represent (0 or > 128) is a policy error,
 * not a lookup, and is rejected as INVALID exactly like the IPv4 reader.
 */
static inline RamshieldShmLookup
ramshield_shm_read_ipv6_ex(const RamshieldShmRuleEntry *table,
                           uint64_t net_hi,
                           uint64_t net_lo,
                           uint8_t prefix_len,
                           uint64_t now_ms,
                           RamshieldShmRuleSnapshot *out)
{
    if (prefix_len == 0 || prefix_len > 128) {
        return RAMSHIELD_SHM_INVALID;
    }
    /* Probe hash is the family-tagged 64-bit fold; the canonical prefix is
     * carried separately so distinct /64s (or other prefix lengths) that
     * fold to the same probe key are still resolved by identity. */
    uint64_t hash = ramshield_ipv6_subnet_key(net_hi);
    return ramshield_shm_read_ex_identity(
        table, hash, now_ms, out,
        /*family=*/6, /* prefix length */ prefix_len,
        net_hi, net_lo);
}

/* Compatibility wrapper: see ramshield_shm_read. */
static inline bool
ramshield_shm_read_ipv6(const RamshieldShmRuleEntry *table,
                        uint64_t net_hi,
                        uint64_t net_lo,
                        uint8_t prefix_len,
                        uint64_t now_ms,
                        RamshieldShmRuleSnapshot *out)
{
    return ramshield_shm_read_ipv6_ex(table, net_hi, net_lo, prefix_len, now_ms, out)
           == RAMSHIELD_SHM_FOUND;
}

/* Clears one slot using the exclusive even→odd writer protocol (mirrors Rust).
 * Returns false if the seqlock could not be acquired. */
static inline bool
ramshield_shm_clear_slot(RamshieldShmRuleEntry *slot, uint64_t now_ms)
{
    bool acquired = false;
    for (int spin = 0; spin < 64; spin++) {
        uint32_t s = atomic_load_explicit(&slot->seq, memory_order_acquire);
        if (s & 1u) {
            continue; /* another writer holds the lock */
        }
        if (atomic_compare_exchange_strong_explicit(
                &slot->seq, &s, s + 1u,
                memory_order_acq_rel, memory_order_acquire)) {
            acquired = true;
            break;
        }
    }
    if (!acquired) {
        return false;
    }
    atomic_store_explicit(&slot->client_hash, 0, memory_order_relaxed);
    atomic_store_explicit(&slot->expires_at_ms, now_ms, memory_order_relaxed);
    atomic_store_explicit(&slot->max_rps, 0, memory_order_relaxed);
    atomic_store_explicit(&slot->tier, RAMSHIELD_TIER_ALLOW, memory_order_relaxed);
    atomic_store_explicit(&slot->flags, 0, memory_order_relaxed);
    atomic_store_explicit(&slot->challenge_seed_lo, 0, memory_order_relaxed);
    atomic_store_explicit(&slot->challenge_seed_hi, 0, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_fetch_add_explicit(&slot->seq, 1, memory_order_release); /* odd → even */
    return true;
}

/* Clears entries through the exclusive writer protocol. Skips slots that
 * remain locked after the spin budget (best-effort flush). */
static inline void
ramshield_shm_flush_all(RamshieldShmRuleEntry *table, uint64_t now_ms)
{
    for (uint32_t i = 0; i < RAMSHIELD_SHM_TABLE_CAPACITY; i++) {
        (void)ramshield_shm_clear_slot(&table[i], now_ms);
    }
}

#endif // RAMSHIELD_SHM_H
