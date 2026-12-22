//! High-Performance Shared Memory Rule Table with OS Fallback
//!
//! Provides a memory-mapped rule table for sub-20ns reverse-proxy
//! lookups with deterministic subnet keys for shared-infrastructure handling.
//!
//! Designed for integration with the ramshield-analytics crate
//! (SubnetHll for IPv6 cardinality, host_bitmap for IPv4).

use memmap2::{MmapMut, MmapOptions};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

pub const SHM_TABLE_CAPACITY: usize = 262_144; // 256K rule slots (~16 MiB at 64 B/slot)
pub const SHM_PROBE_LIMIT: usize = 4;

/// Collision-free Rust/C slot key for an IPv4 network prefix.
/// The splitmix64 finalizer is a bijection: distinct (network, prefix_len)
/// pairs never share a key.
pub fn subnet_key(network: u32, prefix_len: u8) -> u64 {
    let mut h = (u64::from(network) << 32) | u64::from(prefix_len);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    h
}

pub const FLAG_SHARED_INFRA: u8 = 0x01;

#[repr(C, align(64))]
pub struct ShmRuleEntry {
    /// Even values are stable; odd values mean a writer is publishing.
    pub seq: AtomicU32,
    pub client_hash: AtomicU64,   // 0 = Empty
    pub expires_at_ms: AtomicU64, // Absolute Unix epoch (ms)
    /// The 16-byte challenge seed is split into two naturally aligned
    /// atomic 64-bit words so a reader never observes a torn mix of two
    /// writer generations under seqlock.
    pub challenge_seed_lo: AtomicU64, // offset 24
    pub challenge_seed_hi: AtomicU64, // offset 32
    pub max_rps: AtomicU16,       // 0 = Block, >0 = Rate Limit
    pub tier: AtomicU8,           // 0: Allow, 1: Challenge (429+JS), 2: XDP Drop, 3: Block
    pub flags: AtomicU8,          // Bit 0: Shared Infrastructure / CGNAT
    // F-INV-010: canonical rule identity, stored alongside the probe hash so a
    /// 64-bit hash collision (or the IPv6 bit-16 family tag) can never turn a
    /// rule into another rule's rule. Layout keeps the exact 64-byte slot.
    ///   identity_meta bits: [0..8) family (0 = legacy/no identity, 4 = IPv4,
    ///   6 = IPv6), [8..16) prefix_len, [16..32) reserved (0).
    pub identity_meta: AtomicU32, // offset 44
    pub identity_net_hi: AtomicU64, // offset 48: upper 64 bits of canonical network
    pub identity_net_lo: AtomicU64, // offset 56: lower 64 bits of canonical network
}

// Compile-time ABI assertions also run when this crate is cross-compiled. This
// catches architecture-dependent atomic alignment/offset changes before a
// target binary can be produced.
const _: () = {
    assert!(std::mem::size_of::<ShmRuleEntry>() == 64);
    assert!(std::mem::align_of::<ShmRuleEntry>() == 64);
    assert!(std::mem::offset_of!(ShmRuleEntry, seq) == 0);
    assert!(std::mem::offset_of!(ShmRuleEntry, client_hash) == 8);
    assert!(std::mem::offset_of!(ShmRuleEntry, expires_at_ms) == 16);
    assert!(std::mem::offset_of!(ShmRuleEntry, challenge_seed_lo) == 24);
    assert!(std::mem::offset_of!(ShmRuleEntry, challenge_seed_hi) == 32);
    assert!(std::mem::offset_of!(ShmRuleEntry, max_rps) == 40);
    assert!(std::mem::offset_of!(ShmRuleEntry, tier) == 42);
    assert!(std::mem::offset_of!(ShmRuleEntry, flags) == 43);
    assert!(std::mem::offset_of!(ShmRuleEntry, identity_meta) == 44);
    assert!(std::mem::offset_of!(ShmRuleEntry, identity_net_hi) == 48);
    assert!(std::mem::offset_of!(ShmRuleEntry, identity_net_lo) == 56);
};

#[cfg(test)]
mod abi_asserts {
    use super::*;

    #[test]
    fn challenge_seed_lo_is_naturally_aligned() {
        use std::mem::{align_of, size_of};
        assert_eq!(align_of::<ShmRuleEntry>(), 64);
        assert_eq!(size_of::<ShmRuleEntry>(), 64);
        let entry = ShmRuleEntry {
            seq: AtomicU32::new(0),
            client_hash: AtomicU64::new(0),
            expires_at_ms: AtomicU64::new(0),
            challenge_seed_lo: AtomicU64::new(0),
            challenge_seed_hi: AtomicU64::new(0),
            max_rps: AtomicU16::new(0),
            tier: AtomicU8::new(0),
            flags: AtomicU8::new(0),
            identity_meta: AtomicU32::new(0),
            identity_net_hi: AtomicU64::new(0),
            identity_net_lo: AtomicU64::new(0),
        };
        // ptr::addr_of! on a field of a let-bound value works because the value
        // lives for the duration of the statement.
        let offset = std::ptr::addr_of!(entry.challenge_seed_lo) as usize;
        assert_eq!(offset % 8, 0, "challenge_seed_lo must be 8-byte aligned");
    }

    #[test]
    fn challenge_seed_hi_is_naturally_aligned() {
        let entry = ShmRuleEntry {
            seq: AtomicU32::new(0),
            client_hash: AtomicU64::new(0),
            expires_at_ms: AtomicU64::new(0),
            challenge_seed_lo: AtomicU64::new(0),
            challenge_seed_hi: AtomicU64::new(0),
            max_rps: AtomicU16::new(0),
            tier: AtomicU8::new(0),
            flags: AtomicU8::new(0),
            identity_meta: AtomicU32::new(0),
            identity_net_hi: AtomicU64::new(0),
            identity_net_lo: AtomicU64::new(0),
        };
        // ptr::addr_of! on a field of a let-bound value works because the value
        // lives for the duration of the statement.
        let offset = std::ptr::addr_of!(entry.challenge_seed_hi) as usize;
        assert_eq!(offset % 8, 0, "challenge_seed_hi must be 8-byte aligned");
    }
}
/// F-35: one round of SplitMix64 — stdlib-only, no dependency.
fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// F-31: per-boot secret mixed into challenge-seed derivation. Drawn once
/// from the kernel CSPRNG at first use; on read failure fall back to a
/// process-address-derived value so derivation never becomes predictable.
// ponytail: OnceLock u64 beats a keyed-HMAC redesign; if the challenge
// scheme ever needs cross-boot stability, move the secret into the shm
// trailer instead.
fn boot_secret() -> u64 {
    use std::sync::OnceLock;
    static SECRET: OnceLock<u64> = OnceLock::new();
    *SECRET.get_or_init(|| {
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| {
                let mut buf = [0u8; 8];
                std::io::Read::read_exact(&mut f, &mut buf)?;
                Ok(u64::from_le_bytes(buf))
            })
            .unwrap_or_else(|_| {
                // Fallback: pointer entropy is unpredictable to a remote
                // client even if weaker than the CSPRNG.
                (&SECRET as *const _ as u64).rotate_left(17) ^ std::process::id() as u64
            })
    })
}

/// Canonical rule identity for F-INV-010.
///
/// The 64-bit `client_hash` is only a probe index; this struct stores
/// family + prefix_len + canonical network so a probe-hash collision
/// (such as two IPv6 /64 prefixes differing at bit 16) cannot turn
/// one rule into another. A stored identity of 0 means legacy hash-only
/// matching; any other value enables identity-aware lookup.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RuleIdentity {
    /// 0 = legacy / no identity (hash-only matching); 4 = IPv4; 6 = IPv6.
    pub family: u8,
    /// Prefix length in bits.
    pub prefix_len: u8,
    /// Upper 64 bits of the 128-bit canonical network (0 for IPv4).
    pub net_hi: u64,
    /// Lower 64 bits of the 128-bit canonical network (IPv4 network in low 32).
    pub net_lo: u64,
}

impl RuleIdentity {
    /// No identity: hash-only matching, for legacy publishers and tests.
    pub const NONE: RuleIdentity = RuleIdentity {
        family: 0,
        prefix_len: 0,
        net_hi: 0,
        net_lo: 0,
    };

    /// Packed identity word for `ShmRuleEntry::identity_meta`:
    /// bits [0..8) family, [8..16) prefix_len, [16..32) reserved.
    #[inline]
    pub fn meta(&self) -> u32 {
        (self.family as u32) | ((self.prefix_len as u32) << 8)
    }

    /// Whether a slot holding `stored` can be reused for `self`.
    ///
    /// Legacy identity 0 (either side) is hash-only and always compatible.
    /// Two keyed identities are compatible only when they are identical, so a
    /// probe-hash collision with a *different* canonical rule never clobbers it.
    #[inline]
    pub fn compatible_with(&self, stored: RuleIdentity) -> bool {
        stored.family == 0 || self.family == 0 || *self == stored
    }
}

pub struct ShmTableManager {
    _file: std::fs::File,
    mmap: MmapMut,
    pub path: PathBuf,
}

impl ShmTableManager {
    /// Selects /dev/shm if available (Linux), falling back to temp_dir (macOS/Windows/CI)
    /// but avoids /dev/shm when a stale file there (owned by another user) would
    /// cause an SHM init PermissionDenied. In CI or restricted containers, temp_dir
    /// is always used.
    pub fn default_path() -> PathBuf {
        Self::default_path_in(Path::new("/dev/shm"))
    }

    /// Selection rule for `dir` (the real `/dev/shm` or a test double):
    /// usable only when absent (create path will make it) or a regular file
    /// we own; a symlink or foreign-owned file falls back to temp_dir.
    fn default_path_in(dev_shm: &Path) -> PathBuf {
        Self::select_path_in(dev_shm, &std::env::temp_dir())
    }

    fn select_path_in(dev_shm: &Path, temp_dir: &Path) -> PathBuf {
        if dev_shm.exists() && dev_shm.is_dir() {
            let dev_path = dev_shm.join("ramshield_rules");
            // If /dev/shm/ramshield_rules exists and is not writable (e.g. owned by
            // another user, as in package installations), fall back to a usable
            // temp path so benchmarks and tests do not hang on PermissionDenied.
            // F-029: never follow a symlink here and require the file to be a
            // regular file we own. A plain open() follows links, so a local
            // user could pre-plant /dev/shm/ramshield_rules and make the real
            // no-follow open fail, killing startup with no fallback.
            if Self::candidate_usable(&dev_path) {
                return dev_path;
            }
        }
        Self::fallback_path_in(temp_dir)
    }

    /// Pick a writable fallback in `temp_dir`. A shared `/tmp/ramshield_rules`
    /// owned by another user (e.g. a root install leftover) or a planted
    /// symlink must not abort startup for a non-root daemon: use a per-uid
    /// name when the shared candidate is unusable.
    fn fallback_path_in(temp_dir: &Path) -> PathBuf {
        let shared = temp_dir.join("ramshield_rules");
        if Self::candidate_usable(&shared) {
            return shared;
        }
        #[cfg(unix)]
        let uid = unsafe { libc::geteuid() };
        #[cfg(not(unix))]
        let uid = 0;
        let per_uid = temp_dir.join(format!("ramshield_rules.{uid}"));
        if Self::candidate_usable(&per_uid) {
            return per_uid;
        }
        temp_dir.join(format!("ramshield_rules.{uid}.{}", std::process::id()))
    }

    fn candidate_usable(path: &Path) -> bool {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                let ft = meta.file_type();
                let owned = {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        meta.uid() == unsafe { libc::geteuid() }
                    }
                    #[cfg(not(unix))]
                    {
                        true
                    }
                };
                !ft.is_symlink() && ft.is_file() && owned
            }
            Err(_) => true, // absent: the create path will make it
        }
    }

    pub fn open_or_create(path: &Path) -> std::io::Result<Self> {
        let total_size = SHM_TABLE_CAPACITY * std::mem::size_of::<ShmRuleEntry>();
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
            // Refuse to follow a symlink planted at the path. `/dev/shm` is
            // world-writable and sticky, so any local user can pre-plant a
            // symlink named `ramshield_rules`. Without O_NOFOLLOW the daemon
            // would open the symlink target, chmod it to 0600 and resize it to
            // the table size, destroying an arbitrary file.
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        let file = opts.open(path)?;

        // The file we just opened must be a regular file that belongs to us.
        // This closes the remaining hole: another local user can still
        // pre-plant a regular file (or a hard link) at the path, and a
        // privileged daemon would otherwise chmod and resize it. Failing closed
        // here is strictly earlier than the pre-existing `set_permissions`
        // call, which already failed with EPERM for a non-root daemon on a
        // file it did not own.
        //
        // The uid compared against is the EFFECTIVE uid. The daemon performs
        // no privilege drop anywhere in the tree (there is no `setuid`,
        // `setgid` or `seteuid` call site), so the euid is stable for the
        // process lifetime and a file the daemon itself created always
        // matches.
        //
        // What this does NOT close: a hard link to a file owned by the
        // daemon's own user still passes the ownership test, because it *is*
        // owned by that user. Such a file cannot have been planted by a
        // different local user, so it is not the attack this check targets.
        {
            let meta = file.metadata()?;
            if !meta.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} is not a regular file", path.display()),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let euid = unsafe { libc::geteuid() };
                if meta.uid() != euid {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "{} is owned by uid {}, not by this process (uid {})",
                            path.display(),
                            meta.uid(),
                            euid
                        ),
                    ));
                }
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }

        // Grow-only initialization. Never shrink or truncate an active mapping:
        // readers that still hold the old mapping cannot receive SIGBUS from a
        // daemon reopen or log rotation.
        // ponytail: a leftover file from the pre-P0-B 128-byte ABI is read as
        // all-zero-ish garbage here (hash mismatch → empty slots); WAL replay
        // repopulates at boot. If a file must be reset explicitly, add an ABI
        // magic word at offset 0 and invalidate on mismatch.
        if file.metadata()?.len() < total_size as u64 {
            file.set_len(total_size as u64)?;
        }

        // SAFETY: File is at least the mapped size. The mapping is shared with read-only proxies.
        let mmap = unsafe { MmapOptions::new().map_mut(&file)? };
        let mut mmap = mmap;

        // F-34: ABI trailer. A leftover file from an older slot layout must
        // not be mapped as the current one (phantom rules with far-future
        // expiries). The trailer lives past the last slot, so slot indexing
        // (masked by SHM_TABLE_CAPACITY) never reaches it and the C reader is
        // unaffected. Missing/mismatched trailer => zero the table and stamp
        // it; WAL replay repopulates.
        const TRAILER_MAGIC: u64 = 0x5241_4D53_484D_0002; // "RAMSHM" + ABI 2
        let trailer_off = total_size;
        let file_len = file.metadata()?.len();
        let valid = file_len >= (trailer_off + 8) as u64 && {
            let mut buf = [0u8; 8];
            let mut f = file.try_clone()?;
            f.seek(SeekFrom::Start(trailer_off as u64))?;
            f.read_exact(&mut buf)?;
            u64::from_le_bytes(buf) == TRAILER_MAGIC
        };
        if !valid {
            // SAFETY: mmap is exactly total_size bytes and exclusively held
            // here; zeroing it yields all-empty slots (seq 0 is even/stable,
            // client_hash 0 is the empty sentinel).
            unsafe { std::ptr::write_bytes(mmap.as_mut_ptr(), 0, total_size) };
            file.set_len((trailer_off + 8) as u64)?;
            let mut f = file.try_clone()?;
            f.seek(SeekFrom::Start(trailer_off as u64))?;
            f.write_all(&TRAILER_MAGIC.to_le_bytes())?;
            f.sync_all()?;
        }

        Ok(Self {
            _file: file,
            mmap,
            path: path.to_path_buf(),
        })
    }

    #[inline(always)]
    pub fn get_slot(&self, index: usize) -> &ShmRuleEntry {
        let offset = (index & (SHM_TABLE_CAPACITY - 1)) * std::mem::size_of::<ShmRuleEntry>();
        // SAFETY: Offset is masked by (SHM_TABLE_CAPACITY - 1), guaranteeing bounds within mmap.
        // Alignment is guaranteed by repr(C, align(64)).
        unsafe { &*(self.mmap.as_ptr().add(offset) as *const ShmRuleEntry) }
    }

    /// Publish a rule into the shared-memory table.
    ///
    /// Returns `false` when the 8-slot probe window is saturated, a concurrent
    /// writer holds the seqlock, or the selected slot became a live foreign
    /// rule after we observed it. Callers must treat `false` as “projection
    /// failed; userspace enforcement remains authoritative”.
    ///
    /// Writer protocol (must be mirrored by every other writer path):
    /// 1. Select a candidate slot (prefer existing hash, else free/expired).
    /// 2. Acquire exclusive writer ownership by CAS of `seq` even→odd.
    /// 3. Re-validate claim eligibility under the lock.
    /// 4. Write the full payload while `seq` is odd.
    /// 5. Release-fence, then publish stable even `seq`.
    ///
    /// Critical ordering: `client_hash` and every other payload field are
    /// written ONLY while `seq` is odd. Readers that observe an even `seq`
    /// therefore never see a mixed-generation snapshot.
    /// Publish a rule with the default (hash-only) identity. Thin wrapper over
    /// [`publish_rule_identified`](Self::publish_rule_identified) for callers
    /// that have no canonical prefix identity.
    pub fn publish_rule(
        &self,
        client_hash: u64,
        ttl_ms: u64,
        tier: u8,
        max_rps: u16,
        is_shared: bool,
    ) -> bool {
        self.publish_rule_identified(
            client_hash,
            RuleIdentity::NONE,
            ttl_ms,
            tier,
            max_rps,
            is_shared,
        )
    }

    /// Publish a rule with canonical identity, preventing two rules that
    /// hash-collide (e.g. two IPv6 /64 prefixes differing only at bit 16) from
    /// aliasing each other in the shared-memory table.
    ///
    /// Same writer protocol as `publish_rule`, but Phase 1 additionally checks
    /// that an existing slot's stored identity is compatible with the requested
    /// identity, and Phase 5 stores the identity fields.
    pub fn publish_rule_identified(
        &self,
        client_hash: u64,
        identity: RuleIdentity,
        ttl_ms: u64,
        tier: u8,
        max_rps: u16,
        is_shared: bool,
    ) -> bool {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        // Key 0 is the reserved empty-slot sentinel: a reader treats a slot
        // with client_hash == 0 as empty, so a rule published under it would
        // be invisible to every reader. Refuse it rather than publish a rule
        // that can never be enforced.
        if client_hash == 0 {
            return false;
        }

        let primary = client_hash as usize & (SHM_TABLE_CAPACITY - 1);
        let mut selected = None;

        // Phase 1: prefer an existing rule for this hash (canonical probe order).
        // Reuse only when stored identity is compatible with requested identity
        // (legacy identity 0 matches; different keyed identity => hash collision).
        for probe in 0..SHM_PROBE_LIMIT {
            let slot = self.get_slot(primary.wrapping_add(probe));
            let existing_hash = slot.client_hash.load(Ordering::Acquire);
            if existing_hash == client_hash {
                let stored = RuleIdentity {
                    family: (slot.identity_meta.load(Ordering::Relaxed) & 0xff) as u8,
                    prefix_len: ((slot.identity_meta.load(Ordering::Relaxed) >> 8) & 0xff) as u8,
                    net_hi: slot.identity_net_hi.load(Ordering::Relaxed),
                    net_lo: slot.identity_net_lo.load(Ordering::Relaxed),
                };
                if identity.compatible_with(stored) {
                    selected = Some(slot);
                    break;
                }
                // Hash collision with a different canonical rule: keep probing for
                // a free/expired slot rather than clobbering the live rule.
            }
        }
        // Phase 2: first free (0) or expired slot.
        if selected.is_none() {
            for probe in 0..SHM_PROBE_LIMIT {
                let slot = self.get_slot(primary.wrapping_add(probe));
                let existing = slot.client_hash.load(Ordering::Acquire);
                let expires = slot.expires_at_ms.load(Ordering::Acquire);
                if existing == 0 || expires <= now_ms {
                    selected = Some(slot);
                    break;
                }
            }
        }
        let Some(slot) = selected else {
            return false;
        };

        // Phase 3: acquire exclusive writer ownership via seq even→odd CAS.
        // Spin a bounded number of times if another writer holds the lock.
        let mut acquired = false;
        for _ in 0..64 {
            let s = slot.seq.load(Ordering::Acquire);
            if s & 1 != 0 {
                // Another writer is active; brief pause then retry.
                std::hint::spin_loop();
                continue;
            }
            // CAS even → odd claims the writer lock.
            if slot
                .seq
                .compare_exchange(s, s.wrapping_add(1), Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                acquired = true;
                break;
            }
            // Lost the CAS race; retry.
            std::hint::spin_loop();
        }
        if !acquired {
            return false;
        }

        // Phase 4: re-validate under the lock. A concurrent writer may have
        // refreshed this slot between our probe and the CAS.
        let existing = slot.client_hash.load(Ordering::Acquire);
        let expires = slot.expires_at_ms.load(Ordering::Acquire);
        let stored = RuleIdentity {
            family: (slot.identity_meta.load(Ordering::Relaxed) & 0xff) as u8,
            prefix_len: ((slot.identity_meta.load(Ordering::Relaxed) >> 8) & 0xff) as u8,
            net_hi: slot.identity_net_hi.load(Ordering::Relaxed),
            net_lo: slot.identity_net_lo.load(Ordering::Relaxed),
        };
        let claimable = existing == 0
            || expires <= now_ms
            || (existing == client_hash && identity.compatible_with(stored));
        if !claimable {
            // Release writer lock without mutating payload (seq odd → even).
            slot.seq.fetch_add(1, Ordering::Release);
            return false;
        }

        // Phase 5: write full payload while seq is odd.
        // Readers observing even seq will never see a partial update.
        let flags = if is_shared { FLAG_SHARED_INFRA } else { 0 };
        // F-35: the tier-1 challenge seed. Derived from the rule identity and
        // the current 10 s epoch so a reader can issue a stable challenge
        // without a per-packet RNG. Written under the odd-seq window, so a
        // reader never sees a torn seed.
        // F-31: mix in a per-boot secret so the seed is not derivable from
        // the public subnet key + wall clock (which would let a client
        // precompute any challenge/PoW built on it). The secret is drawn
        // once per process from the kernel CSPRNG and never leaves this
        // derivation.
        let seed = splitmix64(client_hash ^ (now_ms / 10_000) ^ boot_secret());
        slot.challenge_seed_lo.store(seed, Ordering::Relaxed);
        slot.challenge_seed_hi
            .store(seed.rotate_left(32), Ordering::Relaxed);
        slot.client_hash.store(client_hash, Ordering::Relaxed);
        slot.tier.store(tier, Ordering::Relaxed);
        slot.max_rps.store(max_rps, Ordering::Relaxed);
        slot.flags.store(flags, Ordering::Relaxed);
        slot.expires_at_ms
            .store(now_ms.saturating_add(ttl_ms), Ordering::Relaxed);
        // F-INV-010: store canonical identity alongside the probe hash.
        slot.identity_meta.store(identity.meta(), Ordering::Relaxed);
        slot.identity_net_hi
            .store(identity.net_hi, Ordering::Relaxed);
        slot.identity_net_lo
            .store(identity.net_lo, Ordering::Relaxed);

        // Phase 6: publish stable snapshot. Release fence ensures all payload
        // stores are globally visible before the even seq is observed.
        std::sync::atomic::fence(Ordering::Release);
        slot.seq.fetch_add(1, Ordering::Release); // odd → even
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_is_fixed_and_cache_aligned() {
        assert_eq!(std::mem::size_of::<ShmRuleEntry>(), 64);
        assert_eq!(std::mem::align_of::<ShmRuleEntry>(), 64);
        // Field offsets must match the C header exactly (P0-B).
        use std::mem::offset_of;
        assert_eq!(offset_of!(ShmRuleEntry, seq), 0);
        assert_eq!(offset_of!(ShmRuleEntry, client_hash), 8);
        assert_eq!(offset_of!(ShmRuleEntry, expires_at_ms), 16);
        assert_eq!(offset_of!(ShmRuleEntry, challenge_seed_lo), 24);
        assert_eq!(offset_of!(ShmRuleEntry, challenge_seed_hi), 32);
        assert_eq!(offset_of!(ShmRuleEntry, max_rps), 40);
        assert_eq!(offset_of!(ShmRuleEntry, tier), 42);
        assert_eq!(offset_of!(ShmRuleEntry, flags), 43);
    }

    #[test]
    fn publish_ends_with_even_seqlock_and_open_never_shrinks_file() {
        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let total = SHM_TABLE_CAPACITY * std::mem::size_of::<ShmRuleEntry>();
        {
            let manager = ShmTableManager::open_or_create(&path).unwrap();
            assert!(manager.publish_rule(7, 60_000, 3, 0, false));
            assert_eq!(manager.get_slot(7).seq.load(Ordering::Acquire) % 2, 0);
        }
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len((total + 4096) as u64)
            .unwrap();
        let _manager = ShmTableManager::open_or_create(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            (total + 4096) as u64
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn bounded_probe_preserves_colliding_rules() {
        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-collision-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = ShmTableManager::open_or_create(&path).unwrap();
        let a = 7u64;
        let b = a + SHM_TABLE_CAPACITY as u64;
        assert!(manager.publish_rule(a, 60_000, 2, 0, false));
        assert!(manager.publish_rule(b, 60_000, 3, 0, false));
        assert_eq!(
            manager
                .get_slot(a as usize)
                .client_hash
                .load(Ordering::Acquire),
            a
        );
        assert_eq!(
            manager
                .get_slot(a as usize + 1)
                .client_hash
                .load(Ordering::Acquire),
            b
        );
        let _ = std::fs::remove_file(path);
    }

    /// F-INV-010: rules sharing a probe hash but differing in canonical
    /// identity must coexist. Without identity-aware publication, a rule
    /// whose probe key collides with another silently clobbers it; with it,
    /// each rule keeps its own slot and its own family/prefix/network.
    #[test]
    fn identity_aware_publish_preserves_hash_collisions() {
        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-identity-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = ShmTableManager::open_or_create(&path).unwrap();
        let hash = 7u64;
        // Same probe hash, three distinct canonical rules:
        //   IPv4 10.0.0.0/24, IPv6 2001:db8::/64, IPv6 2001:db8:0:1::/64
        //   (the two IPv6 prefixes differ only at bit 16 of the upper 64 bits).
        let v4 = RuleIdentity {
            family: 4,
            prefix_len: 24,
            net_hi: 0,
            net_lo: 0x0a00_0000,
        };
        let v6a = RuleIdentity {
            family: 6,
            prefix_len: 64,
            net_hi: 0x2001_0db8_0000_0000,
            net_lo: 0,
        };
        let v6b = RuleIdentity {
            family: 6,
            prefix_len: 64,
            net_hi: 0x2001_0db8_0001_0000,
            net_lo: 0,
        };
        assert_ne!(v6a, v6b, "bit-16 prefixes must have distinct identities");
        assert!(manager.publish_rule_identified(hash, v4, 60_000, 2, 0, false));
        assert!(manager.publish_rule_identified(hash, v6a, 60_000, 1, 0, false));
        assert!(manager.publish_rule_identified(hash, v6b, 60_000, 3, 0, false));

        // Each lands in a different probe slot with its own identity intact.
        let expected = [v4, v6a, v6b];
        let tiers = [2u8, 1, 3];
        for (i, ident) in expected.iter().enumerate() {
            let slot = manager.get_slot(hash as usize + i);
            assert_eq!(slot.client_hash.load(Ordering::Acquire), hash);
            let stored = RuleIdentity {
                family: (slot.identity_meta.load(Ordering::Relaxed) & 0xff) as u8,
                prefix_len: ((slot.identity_meta.load(Ordering::Relaxed) >> 8) & 0xff) as u8,
                net_hi: slot.identity_net_hi.load(Ordering::Relaxed),
                net_lo: slot.identity_net_lo.load(Ordering::Relaxed),
            };
            assert_eq!(stored, *ident, "slot {i} lost its canonical identity");
            assert_eq!(slot.tier.load(Ordering::Acquire), tiers[i]);
        }

        // Re-publishing v4 refreshes only its own slot, never v6b's.
        assert!(manager.publish_rule_identified(hash, v4, 60_000, 3, 0, false));
        assert_eq!(
            manager.get_slot(hash as usize).tier.load(Ordering::Acquire),
            3
        );
        assert_eq!(
            manager
                .get_slot(hash as usize + 2)
                .tier
                .load(Ordering::Acquire),
            3
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ttl_saturates_instead_of_wrapping() {
        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-ttl-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = ShmTableManager::open_or_create(&path).unwrap();
        assert!(manager.publish_rule(17, u64::MAX, 3, 0, false));
        assert_eq!(
            manager.get_slot(17).expires_at_ms.load(Ordering::Acquire),
            u64::MAX
        );
        let _ = std::fs::remove_file(path);
    }

    #[cfg(unix)]
    #[test]
    fn shm_file_is_owner_only_on_creation() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-mode-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _manager = ShmTableManager::open_or_create(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_writers_preserve_even_seq_and_no_torn_hash() {
        use std::sync::Arc;
        use std::thread;

        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-stress-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = Arc::new(ShmTableManager::open_or_create(&path).unwrap());
        let mut handles = Vec::new();
        for t_id in 0..8u64 {
            let mgr = Arc::clone(&manager);
            handles.push(thread::spawn(move || {
                for i in 0..200u64 {
                    // Distinct hashes that still collide into nearby probe windows.
                    let hash = (t_id << 16) ^ i.wrapping_mul(0x9E37_79B9);
                    let _ = mgr.publish_rule(hash, 60_000, 3, 0, false);
                }
            }));
        }
        for h in handles {
            h.join().expect("writer thread");
        }

        // Every occupied slot must end on an even seq; client_hash must be
        // stable under a double-read (seqlock reader pattern).
        for idx in 0..SHM_TABLE_CAPACITY {
            let slot = manager.get_slot(idx);
            let s1 = slot.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                // Transient writer should not remain after join.
                panic!("slot {idx} left with odd seq after writers finished");
            }
            let h1 = slot.client_hash.load(Ordering::Acquire);
            let s2 = slot.seq.load(Ordering::Acquire);
            assert_eq!(s1, s2, "seq changed mid-read on slot {idx}");
            if h1 != 0 {
                let h2 = slot.client_hash.load(Ordering::Acquire);
                assert_eq!(h1, h2, "torn client_hash on slot {idx}");
            }
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_same_hash_writers_leave_consistent_rule() {
        use std::sync::Arc;
        use std::thread;

        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-samehash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = Arc::new(ShmTableManager::open_or_create(&path).unwrap());
        let hash = 42u64;
        let mut handles = Vec::new();
        for tier in 0..4u8 {
            let mgr = Arc::clone(&manager);
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    let _ = mgr.publish_rule(hash, 30_000, tier, 10, false);
                }
            }));
        }
        for h in handles {
            h.join().expect("writer thread");
        }
        let slot = manager.get_slot(hash as usize);
        let seq = slot.seq.load(Ordering::Acquire);
        assert_eq!(seq % 2, 0, "must finish even");
        assert_eq!(
            slot.client_hash.load(Ordering::Acquire),
            hash,
            "same-hash writers must leave the canonical hash"
        );
        // Seqlock double-read, reader protocol: a torn read (tier from seq N,
        // value from N+1) must never be observable as a stable pair. Retry
        // until the sequence is even AND unchanged — seq1==seq2 alone passes
        // when both are odd (writer mid-write).
        let (_, tier, _) = loop {
            let s1 = slot.seq.load(Ordering::Acquire);
            let t = slot.tier.load(Ordering::Acquire);
            let s2 = slot.seq.load(Ordering::Acquire);
            if s2 == s1 && s1.is_multiple_of(2) {
                break (s1, t, s2);
            }
        };
        assert!(tier <= 3, "tier out of range: {tier}");
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod path_safety {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Unique scratch directory under the system temp dir.
    ///
    /// `ramshield-cgnat` has no `tempfile` dev-dependency, so the test builds
    /// and removes its own directory instead of adding a dependency.
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ramshield-cgnat-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// P1: a symlink planted at the shared-memory path must not be followed.
    ///
    /// `/dev/shm` is world-writable and sticky, so any local user can
    /// pre-plant a symlink named `ramshield_rules` pointing at a file the
    /// daemon can reach. The daemon then opens the target, chmods it to 0600
    /// and resizes it to the rules-table size — destroying an arbitrary file.
    #[test]
    fn open_or_create_refuses_a_symlink_at_the_path() {
        let dir = scratch("symlink");
        let target = dir.join("victim");
        let link = dir.join("ramshield_rules");
        std::fs::write(&target, b"do not touch").expect("write victim");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        let before = std::fs::metadata(&target).expect("stat victim");

        let result = ShmTableManager::open_or_create(&link);
        assert!(
            result.is_err(),
            "open_or_create must refuse a symlink at the shared-memory path"
        );

        let after = std::fs::metadata(&target).expect("stat victim");
        assert_eq!(
            before.len(),
            after.len(),
            "the symlink target must not be resized"
        );
        assert_eq!(
            std::fs::read(&target).expect("read victim"),
            b"do not touch",
            "the symlink target content must be intact"
        );
        assert_eq!(
            before.permissions().mode() & 0o777,
            after.permissions().mode() & 0o777,
            "the symlink target mode must not be changed"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// P1: a FIFO (or any non-regular file) at the path must not be used as
    /// the rules table. Opening a FIFO for read+write would block forever.
    #[test]
    fn open_or_create_refuses_a_non_regular_file() {
        let dir = scratch("fifo");
        let path = dir.join("ramshield_rules");
        // A plain file that is not the table is fine, but a directory is not.
        std::fs::create_dir(&path).expect("mkdir");

        let result = ShmTableManager::open_or_create(&path);
        assert!(
            result.is_err(),
            "open_or_create must refuse a non-regular file at the path"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// F-34: a leftover file from an older ABI (no trailer) must be zeroed,
    /// not mapped as the current layout — otherwise garbage slots with
    /// far-future expiries become phantom blocks.
    #[test]
    fn legacy_file_without_trailer_is_zeroed() {
        let path = std::env::temp_dir().join(format!(
            "ramshield-shm-legacy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let total = SHM_TABLE_CAPACITY * std::mem::size_of::<ShmRuleEntry>();
        std::fs::write(&path, vec![0xFFu8; total + 4096]).unwrap();
        let mgr = ShmTableManager::open_or_create(&path).unwrap();
        assert_eq!(
            mgr.get_slot(0).client_hash.load(Ordering::Acquire),
            0,
            "legacy garbage must not survive as a rule"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            (total + 8) as u64,
            "trailer must be stamped"
        );
        let _ = std::fs::remove_file(path);
    }

    /// The C slot-key hash and the Rust one must agree.
    ///
    /// A rule published by the Rust writer is looked up by the C reader. If
    /// the two hashes diverge, the reader looks in a slot the writer never
    /// touched, and every rule is silently unenforced. The same vectors are
    /// pinned by `scripts/shm_lookup_contract.c`, so a change to either
    /// implementation breaks one of the two tests.
    #[test]
    fn c_and_rust_slot_key_hash_agree() {
        assert_eq!(subnet_key(0xC000_0200, 24), 0xb73f_8a41_e96f_3a80);
        assert_eq!(subnet_key(0xC000_0200, 0), 0xe835_f38f_3e01_5771);
        // The C ipv4 variant masks the client IP to the prefix first, so
        // these are the masked-network vectors.
        assert_eq!(subnet_key(0xC633_6400, 24), 0xe281_f370_c880_0982);
        assert_eq!(subnet_key(0xC633_6401, 32), 0xbdbb_4c16_5c4b_2b43);
        // Distinct canonical prefixes must never share a key (F-012).
        assert_ne!(subnet_key(0xC000_0200, 24), subnet_key(0xC000_0238, 32));
    }

    /// A rule published under the reserved key 0 would be invisible to every
    /// reader, because a slot with client_hash == 0 is the empty-slot
    /// sentinel. The publisher must refuse it.
    #[test]
    fn publish_refuses_the_reserved_zero_key() {
        // `scratch` returns a directory; the table is a file inside it.
        let path = scratch("zero-key").join("rules.shm");
        let mgr = ShmTableManager::open_or_create(&path).expect("open");
        assert!(
            !mgr.publish_rule(0, 60_000, 2, 0, false),
            "a rule under the reserved key 0 must be refused, not published"
        );
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    fn test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rs-shm-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn symlink_at_default_path_falls_back() {
        // Exercise the real selection rule via select_path_in with test
        // doubles for /dev/shm and temp_dir (F-029).
        let dev = test_dir("dev");
        let tmp = test_dir("tmp");
        let link = dev.join("ramshield_rules");
        std::os::unix::fs::symlink(dev.join("target"), &link).unwrap();
        // A planted symlink at the candidate path must not be selected.
        assert_eq!(
            ShmTableManager::select_path_in(&dev, &tmp),
            tmp.join("ramshield_rules"),
            "symlink at the default path must fall back to temp_dir (F-029)"
        );
        // A regular owned file at /dev/shm stays usable.
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, b"x").unwrap();
        assert_eq!(
            ShmTableManager::select_path_in(&dev, &tmp),
            link,
            "a regular owned file at the candidate path must be used"
        );
        let _ = std::fs::remove_dir_all(&dev);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn foreign_temp_candidate_uses_per_uid_fallback() {
        // A foreign-owned leftover (e.g. root /tmp/ramshield_rules) or a
        // planted symlink in shared /tmp must not abort startup with EACCES.
        let tmp = test_dir("fallback");
        let blocked = tmp.join("ramshield_rules");
        std::os::unix::fs::symlink(tmp.join("target"), &blocked).unwrap();
        let uid = unsafe { libc::geteuid() };
        let selected = ShmTableManager::fallback_path_in(&tmp);
        assert_eq!(
            selected,
            tmp.join(format!("ramshield_rules.{uid}")),
            "unusable shared temp candidate must fall back to a per-uid name"
        );
        assert!(!selected.exists(), "per-uid fallback starts fresh");
        // An owned regular file in temp_dir remains usable.
        std::fs::remove_file(&blocked).unwrap();
        std::fs::write(&blocked, b"x").unwrap();
        assert_eq!(ShmTableManager::fallback_path_in(&tmp), blocked);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
