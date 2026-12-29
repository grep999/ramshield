use super::*;
use ramshield_metrics::Metrics;

/// Deterministic applier recording dataplane ops — lets tests assert the
/// exact block/unblock sequence the service issues.
struct RecordingApplier {
    log: std::sync::Arc<std::sync::Mutex<Vec<(String, IpAddr)>>>,
}
impl RecordingApplier {
    fn new() -> Self {
        Self {
            log: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
}
#[async_trait::async_trait]
impl XdpApplier for RecordingApplier {
    fn apply_block(
        &mut self,
        ip: IpAddr,
        _d: Uuid,
        _ttl_seconds: u64,
    ) -> Result<(), EnforcementError> {
        self.log.lock().unwrap().push(("block".into(), ip));
        Ok(())
    }
    fn apply_unblock(&mut self, ip: IpAddr, _d: Uuid) -> Result<(), EnforcementError> {
        self.log.lock().unwrap().push(("unblock".into(), ip));
        Ok(())
    }
    fn reconcile(
        &mut self,
        _expected: &[IpAddr],
        _expected_cidrs: &[IpNetwork],
        _expected_ttl: &std::collections::HashMap<IpAddr, Option<u64>>,
    ) -> Result<ReconciliationState, EnforcementError> {
        Ok(ReconciliationState {
            last_wal_lsn: 0,
            pending_blocks: Vec::new(),
            pending_unblocks: Vec::new(),
            evicted_count: 0,
        })
    }
    fn configure_trusted_overlay(&mut self, _cidrs: &[IpNetwork]) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn configure_autonomous(
        &mut self,
        _enabled: bool,
        _syn_pps_per_cpu: u64,
        _udp_pps_per_cpu: u64,
        _packet_pps_per_cpu: u64,
        _window_ms: u64,
    ) -> Result<(), EnforcementError> {
        Ok(())
    }
}

fn svc(xdp: Box<dyn XdpApplier>) -> EnforcementService {
    let store = Arc::new(Store::new(16));
    store.traffic.ram_limit_mb.store(512, Ordering::Relaxed);
    EnforcementService::new(
        store,
        Arc::new(Metrics::new()),
        xdp,
        Arc::new(AtomicBool::new(false)),
    )
}

fn svc_with_wal(xdp: Box<dyn XdpApplier>, dir: &str) -> EnforcementService {
    svc(xdp).with_wal(Arc::new(
        Wal::open(
            dir,
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    ))
}

/// Path of the next segment RAMWAL would create in `dir`. Used to poison
/// a rotation target: a directory at that path makes the segment create
/// fail with EISDIR, so the append fails before any state change.
fn next_segment_path(dir: &std::path::Path) -> std::path::PathBuf {
    let highest = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name();
            let name = name.to_str()?;
            let idx = name.strip_prefix("segment-")?.strip_suffix(".rwl")?;
            idx.parse::<u64>().ok()
        })
        .max()
        .expect("at least one segment must exist after the first append");
    dir.join(format!("segment-{:020}.rwl", highest + 1))
}

/// 64 B segments: every append rotates, so the rotation open of the NEXT
/// segment is where a failure lands. Deterministic WAL-failure injection.
fn svc_with_tiny_wal(dir: &std::path::Path) -> EnforcementService {
    svc(Box::new(RecordingApplier::new())).with_wal(Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64,
            0,
        )
        .unwrap(),
    ))
}

/// Documented architecture contract, TTL item: a due lease is retained
/// until unblock SUCCEEDS. Old code detached the ring card BEFORE the
/// unblock attempt and dropped it on failure, so one transient WAL or
/// storage error converted a temporary block into a permanent one —
/// the IP silently never released.
#[tokio::test]
async fn ttl_lease_retries_after_failed_unblock() {
    let dir = std::env::temp_dir().join(format!("rs_enf_retry_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = svc_with_tiny_wal(&dir);
    s.store.traffic.ram_limit_mb.store(512, Ordering::Relaxed);
    let target = ip([10, 60, 0, 9]);
    // The block append succeeds and rotates past segment 0. Poison the
    // NEXT rotation target so the unblock's append hits EISDIR: the WAL
    // fails durably-first, before any state change. The next index is
    // discovered from the directory (a single 64-byte record may rotate
    // more than once, so a hardcoded index would already exist).
    s.enforce(block_cmd(target, 1)).await.unwrap();
    let next_seg = next_segment_path(&dir);
    std::fs::create_dir_all(&next_seg).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    s.expire_due().await;
    assert!(
        s.blocked_ips.contains(&target),
        "failed unblock must not remove the block state"
    );
    assert!(
        s.expirations.contains_key(&target),
        "failed TTL unblock must re-arm the lease for retry"
    );
    s.check_ring_invariant();
    // Recovery: remove the poison. The poisoned WAL must be reopened —
    // RAMWAL permanently poisons on rotation failure, so reusing the
    // same handle never recovers. Re-create the service with a fresh WAL
    // opened on the same directory; the unblock record is still pending.
    std::fs::remove_dir_all(&next_seg).unwrap();
    // RAMWAL permanently poisons on rotation failure. Reopen the WAL
    // handle: records already on disk survive (the recovery scanner
    // re-reads all segments) and the writer is reclaimed.
    s.wal.as_ref().unwrap().reopen().unwrap();
    // Re-arm deadline is +1s at second-granularity buckets; give it the
    // full slack the ring resolution allows.
    tokio::time::sleep(std::time::Duration::from_millis(2200)).await;
    s.expire_due().await;
    assert!(
        !s.blocked_ips.contains(&target),
        "once WAL works again, the retried lease must unblock"
    );
    assert!(s.expirations.is_empty() && s.buckets.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// P2 audit + early-release basis: XDP drop events are attributed to
/// userspace-blocked IPs ONLY. Invariant: attribution is observability
/// (audit counters, zero-drop gauge) — it never enters detection or the
/// forecaster/learning path, because a drop is a consequence of our own
/// block, not independent threat evidence. Drops with no matching block
/// are kernel/userspace drift indicators, counted separately.
#[tokio::test]
async fn drop_attribution_counts_blocked_ips_only() {
    let target = ip([10, 70, 0, 1]);
    let stranger = ip([10, 70, 0, 2]);
    let mut applier = DroppingApplier::new();
    applier.events = vec![
        XdpDropEvent {
            ip: target,
            ts_ns: 1,
            slot: 0,
        },
        XdpDropEvent {
            ip: target,
            ts_ns: 2,
            slot: 0,
        },
        XdpDropEvent {
            ip: stranger,
            ts_ns: 3,
            slot: 0,
        },
    ];
    let mut s = svc(Box::new(applier));
    s.enforce(block_cmd(target, 60)).await.unwrap();
    let drops = s.xdp.drain_drop_events();
    s.attribute_drops(drops);
    assert_eq!(s.drops_by_blocked.get(&target), Some(&2));
    assert_eq!(
        s.drops_by_blocked.len(),
        1,
        "unblocked IP must not accrue attribution"
    );
    assert_eq!(s.metrics.xdp_attribution_gaps.load(Ordering::Relaxed), 1);
    // target now has drops → no zero-drop blocked IPs.
    assert_eq!(
        s.metrics.xdp_blocked_ips_zero_drops.load(Ordering::Relaxed),
        0
    );
    // Unblock clears attribution — a later re-block starts at zero.
    s.enforce(unblock_cmd(target)).await.unwrap();
    assert!(s.drops_by_blocked.is_empty());
}

#[tokio::test]
async fn zero_drop_gauge_tracks_unseen_blocks() {
    let a = ip([10, 71, 0, 1]);
    let b = ip([10, 71, 0, 2]);
    let mut s = svc(Box::new(DroppingApplier::new()));
    s.enforce(block_cmd(a, 60)).await.unwrap();
    s.enforce(block_cmd(b, 60)).await.unwrap();
    s.attribute_drops(Vec::new());
    assert_eq!(
        s.metrics.xdp_blocked_ips_zero_drops.load(Ordering::Relaxed),
        2
    );
    s.attribute_drops(vec![XdpDropEvent {
        ip: a,
        ts_ns: 1,
        slot: 0,
    }]);
    assert_eq!(
        s.metrics.xdp_blocked_ips_zero_drops.load(Ordering::Relaxed),
        1
    );
}

struct DroppingApplier {
    events: Vec<XdpDropEvent>,
}
impl DroppingApplier {
    fn new() -> Self {
        Self { events: Vec::new() }
    }
}
#[async_trait::async_trait]
impl XdpApplier for DroppingApplier {
    fn apply_block(&mut self, _: IpAddr, _: Uuid, _: u64) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn apply_unblock(&mut self, _: IpAddr, _: Uuid) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn reconcile(
        &mut self,
        _: &[IpAddr],
        _: &[IpNetwork],
        _: &std::collections::HashMap<IpAddr, Option<u64>>,
    ) -> Result<ReconciliationState, EnforcementError> {
        Ok(ReconciliationState {
            last_wal_lsn: 0,
            pending_blocks: Vec::new(),
            pending_unblocks: Vec::new(),
            evicted_count: 0,
        })
    }
    fn drain_drop_events(&mut self) -> Vec<XdpDropEvent> {
        std::mem::take(&mut self.events)
    }
    fn configure_trusted_overlay(&mut self, _cidrs: &[IpNetwork]) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn configure_autonomous(
        &mut self,
        _enabled: bool,
        _syn_pps_per_cpu: u64,
        _udp_pps_per_cpu: u64,
        _packet_pps_per_cpu: u64,
        _window_ms: u64,
    ) -> Result<(), EnforcementError> {
        Ok(())
    }
}

fn block_cmd(ip: IpAddr, ttl: u64) -> EnforceCommand {
    EnforceCommand {
        decision_id: Uuid::new_v4(),
        policy_version: 1,
        source: "test".into(),
        actor: "test".into(),
        timestamp_utc: 0,
        ttl_seconds: ttl,
        reason: "high_rps".into(),
        ip,
        cidr: None,
        action: EnforceAction::Block,
        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
    }
}
fn unblock_cmd(ip: IpAddr) -> EnforceCommand {
    EnforceCommand {
        decision_id: Uuid::new_v4(),
        policy_version: 1,
        source: "test".into(),
        actor: "test".into(),
        timestamp_utc: 0,
        ttl_seconds: 0,
        reason: "manual".into(),
        ip,
        cidr: None,
        action: EnforceAction::Unblock,
        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
    }
}

fn ip(a: [u8; 4]) -> IpAddr {
    IpAddr::from(a)
}

fn block_cidr_command(network: IpNetwork, ttl: u64) -> EnforceCommand {
    EnforceCommand {
        decision_id: Uuid::new_v4(),
        policy_version: 1,
        source: "test".into(),
        actor: "test".into(),
        timestamp_utc: 0,
        ttl_seconds: ttl,
        reason: "high_rps".into(),
        ip: network.addr(),
        cidr: Some(network),
        action: EnforceAction::Block,
        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
    }
}

fn unblock_cidr_command(network: IpNetwork) -> EnforceCommand {
    EnforceCommand {
        decision_id: Uuid::new_v4(),
        policy_version: 1,
        source: "test".into(),
        actor: "test".into(),
        timestamp_utc: 0,
        ttl_seconds: 0,
        reason: "manual".into(),
        ip: network.addr(),
        cidr: Some(network),
        action: EnforceAction::Unblock,
        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
    }
}

/// D0 regression: a CIDR block must NOT create an IP detention on the
/// prefix's representative address (`192.0.2.0` for `192.0.2.0/24`).
/// The two detention domains are independent.
#[tokio::test]
async fn cidr_block_does_not_block_representative_ip() {
    let net = IpNetwork::new("192.0.2.0".parse().unwrap(), 24).unwrap();
    let representative = net.addr();
    let mut s = svc(Box::new(RecordingApplier::new()));

    s.enforce(block_cidr_command(net, 0)).await.unwrap();

    // No IpRecord with a Blocked state may exist for the representative —
    // CIDR detention lives ONLY in active_cidrs, not the IP store.
    assert!(
        !s.store
            .get(&representative)
            .and_then(|v| match v {
                Value::IpRecord(r) => Some(r),
                _ => None,
            })
            .map(|r| matches!(r.block_state, BlockState::Blocked { .. }))
            .unwrap_or(false),
        "CIDR block created an explicit IP block on {}",
        representative
    );
    assert!(
        !s.blocked_ips.contains(&representative),
        "CIDR block inserted the representative into the explicit block set"
    );
    assert!(s.store.active_cidrs.contains_key(&net));
}

/// D1 regression: a CIDR unblock must NOT destroy an independent
/// explicit IP detention on the prefix's representative address.
#[tokio::test]
async fn cidr_unblock_does_not_remove_explicit_ip_block() {
    let net = IpNetwork::new("192.0.2.0".parse().unwrap(), 24).unwrap();
    let ip0 = net.addr();
    let mut s = svc(Box::new(RecordingApplier::new()));

    s.enforce(block_cmd(ip0, 0)).await.unwrap();
    s.enforce(block_cidr_command(net, 0)).await.unwrap();
    s.enforce(unblock_cidr_command(net)).await.unwrap();

    assert!(
        s.blocked_ips.contains(&ip0),
        "CIDR unblock cleared an unrelated explicit IP block on {}",
        ip0
    );
    match s.store.get(&ip0).unwrap() {
        Value::IpRecord(r) => assert!(
            matches!(r.block_state, BlockState::Blocked { .. }),
            "explicit IP block_state was cleared by a CIDR unblock"
        ),
        _ => panic!("expected IP record"),
    }
    assert!(!s.store.active_cidrs.contains_key(&net));
}

/// D1 regression: a CIDR unblock must NOT purge the IP TTL of an
/// unrelated explicit detention.
#[tokio::test]
async fn cidr_unblock_does_not_purge_explicit_ip_ttl() {
    let net = IpNetwork::new("198.51.100.0".parse().unwrap(), 24).unwrap();
    let ip0 = net.addr();
    let mut s = svc(Box::new(RecordingApplier::new()));

    s.enforce(block_cmd(ip0, 3600)).await.unwrap();
    s.enforce(block_cidr_command(net, 3600)).await.unwrap();
    s.enforce(unblock_cidr_command(net)).await.unwrap();

    assert!(
        s.expirations.contains_key(&ip0),
        "CIDR unblock detached the explicit IP TTL for {}",
        ip0
    );
    assert!(!s.cidr_expirations.contains_key(&net));
}

/// D3/D4 semantic matrix: explicit IP and CIDR detention are independent
/// and each survives removal of the other.
#[tokio::test]
async fn detention_domain_independence_matrix() {
    let net = IpNetwork::new("203.0.113.0".parse().unwrap(), 24).unwrap();
    let ip0 = net.addr();
    let mut s = svc(Box::new(RecordingApplier::new()));

    // none → not detained
    assert!(!s.blocked_ips.contains(&ip0));
    assert!(s.store.is_blocked_by_cidr(&ip0).is_none());

    // IP only
    s.enforce(block_cmd(ip0, 0)).await.unwrap();
    assert!(s.blocked_ips.contains(&ip0));
    assert!(s.store.is_blocked_by_cidr(&ip0).is_none());

    // IP + CIDR → both domains hold
    s.enforce(block_cidr_command(net, 0)).await.unwrap();
    assert!(s.blocked_ips.contains(&ip0));
    assert_eq!(s.store.is_blocked_by_cidr(&ip0), Some(net));

    // IP unblock → still detained by CIDR
    s.enforce(unblock_cmd(ip0)).await.unwrap();
    assert!(!s.blocked_ips.contains(&ip0));
    assert_eq!(s.store.is_blocked_by_cidr(&ip0), Some(net));

    // CIDR unblock → clean
    s.enforce(unblock_cidr_command(net)).await.unwrap();
    assert!(!s.blocked_ips.contains(&ip0));
    assert!(s.store.is_blocked_by_cidr(&ip0).is_none());
}

/// D4 mirror: CIDR first, then explicit IP, then CIDR unblock — the
/// explicit IP must remain.
#[tokio::test]
async fn explicit_ip_survives_cidr_unblock_when_cidr_was_first() {
    let net = IpNetwork::new("203.0.113.0".parse().unwrap(), 24).unwrap();
    let ip0 = net.addr();
    let mut s = svc(Box::new(RecordingApplier::new()));

    s.enforce(block_cidr_command(net, 0)).await.unwrap();
    s.enforce(block_cmd(ip0, 0)).await.unwrap();
    assert!(s.blocked_ips.contains(&ip0));
    assert_eq!(s.store.is_blocked_by_cidr(&ip0), Some(net));

    s.enforce(unblock_cidr_command(net)).await.unwrap();
    assert!(
        s.blocked_ips.contains(&ip0),
        "CIDR unblock must not disturb an explicit IP detention"
    );
    assert!(s.store.is_blocked_by_cidr(&ip0).is_none());
}

/// D4 mirror the other way: CIDR only, then CIDR unblock → clean.
#[tokio::test]
async fn cidr_only_unblock_clears_detention() {
    let net = IpNetwork::new("203.0.113.0".parse().unwrap(), 24).unwrap();
    let ip0 = net.addr();
    let mut s = svc(Box::new(RecordingApplier::new()));

    s.enforce(block_cidr_command(net, 0)).await.unwrap();
    assert_eq!(s.store.is_blocked_by_cidr(&ip0), Some(net));

    s.enforce(unblock_cidr_command(net)).await.unwrap();
    assert!(s.store.is_blocked_by_cidr(&ip0).is_none());
}

#[tokio::test]
async fn block_then_unblock_reaches_dataplane_once() {
    let mut s = svc(Box::new(RecordingApplier::new()));
    let target = ip([9, 9, 9, 9]);
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    s.enforce(unblock_cmd(target)).await.unwrap();
    // Dataplane saw both ops: blocked_ips empty after unblock proves the
    // unblock path ran; store record is Clean.
    assert!(!s.blocked_ips.contains(&target));
    let rec = s.store.get(&target).unwrap();
    match rec {
        Value::IpRecord(r) => assert_eq!(r.block_state, BlockState::Clean),
        _ => panic!("wrong value type"),
    }
}

#[tokio::test]
async fn duplicate_decision_is_idempotent() {
    let applier = RecordingApplier::new();
    let log = applier.log.clone();
    let mut s = svc(Box::new(applier));
    let target = ip([9, 9, 9, 8]);
    let cmd = block_cmd(target, 0);
    let first = s.enforce(cmd.clone()).await.unwrap();
    let second = s.enforce(cmd).await.unwrap();
    // One dataplane op AND the cached result is what the retry consumer gets:
    // `blocked_ips.len()==1` alone passes even if the block is re-projected.
    assert_eq!(s.blocked_ips.len(), 1);
    // Snapshot under one lock: the assert's message arg re-locking while the
    // scrutinee guard is alive deadlocks the same thread on failure — the
    // panic would hang instead of reporting.
    let (applied, snap) = {
        let g = log.lock().unwrap();
        (g.len(), format!("{g:?}"))
    };
    assert_eq!(
        applied, 1,
        "duplicate decision must not re-apply to the dataplane: {snap}"
    );
    assert_eq!(
        first, second,
        "replay must return the cached original result"
    );
}

#[test]
fn restore_cidr_keeps_userspace_state_when_xdp_fails() {
    let mut s = svc(Box::new(FailingApplier));
    let v4 = IpNetwork::new("198.51.100.0".parse().unwrap(), 24).unwrap();
    let v6 = IpNetwork::new("2001:db8::".parse().unwrap(), 64).unwrap();
    s.restore_cidr_blocks([(v4, 60), (v6, 0)]);
    assert!(
        s.store.active_cidrs.contains_key(&v4),
        "v4 CIDR must remain authoritative"
    );
    assert!(
        s.store.active_cidrs.contains_key(&v6),
        "v6 CIDR must remain authoritative"
    );
    assert!(s.cidr_expirations.contains_key(&v4));
    assert!(!s.cidr_expirations.contains_key(&v6));
}

/// A dataplane-failing applier: storage and WAL still commit, kernel does
/// not. Used by the idempotency + dataplane-failure contracts.
struct FailingApplier;
#[async_trait::async_trait]
impl XdpApplier for FailingApplier {
    fn apply_block(&mut self, _: IpAddr, _: Uuid, _: u64) -> Result<(), EnforcementError> {
        Err(EnforcementError::Xdp("kernel gone".into()))
    }
    fn apply_unblock(&mut self, _: IpAddr, _: Uuid) -> Result<(), EnforcementError> {
        Err(EnforcementError::Xdp("kernel gone".into()))
    }
    fn reconcile(
        &mut self,
        _: &[IpAddr],
        _: &[IpNetwork],
        _: &std::collections::HashMap<IpAddr, Option<u64>>,
    ) -> Result<ReconciliationState, EnforcementError> {
        Ok(ReconciliationState {
            last_wal_lsn: 0,
            pending_blocks: Vec::new(),
            pending_unblocks: Vec::new(),
            evicted_count: 0,
        })
    }
    fn configure_trusted_overlay(&mut self, _cidrs: &[IpNetwork]) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn configure_autonomous(
        &mut self,
        _enabled: bool,
        _syn_pps_per_cpu: u64,
        _udp_pps_per_cpu: u64,
        _packet_pps_per_cpu: u64,
        _window_ms: u64,
    ) -> Result<(), EnforcementError> {
        Ok(())
    }
}

/// Documented architecture contract, idempotency item: a duplicate
/// decision_id must return the ORIGINAL EnforceResult. The old code
/// remembered only the id and fabricated a fresh success
/// (`xdp_applied: true`) even when the first attempt had failed on the
/// dataplane — the operator could not see that the kernel never got the
/// block, and a retry consumer would read a lie.
#[tokio::test]
async fn duplicate_decision_returns_original_result() {
    let store = Arc::new(Store::new(16));
    store.traffic.ram_limit_mb.store(512, Ordering::Relaxed);
    let mut s = EnforcementService::new(
        store,
        Arc::new(Metrics::new()),
        Box::new(FailingApplier),
        Arc::new(AtomicBool::new(false)),
    );
    let target = ip([9, 9, 9, 3]);
    let cmd = block_cmd(target, 0);
    let first = s.enforce(cmd.clone()).await.unwrap();
    assert!(
        !first.xdp_applied,
        "test premise: first application failed on the dataplane"
    );
    let second = s.enforce(cmd).await.unwrap();
    assert_eq!(
        first, second,
        "duplicate decision_id must return the cached original result"
    );
}

#[tokio::test]
async fn unspecified_ip_rejected() {
    let mut s = svc(Box::new(RecordingApplier::new()));
    let err = s.enforce(block_cmd(IpAddr::from([0, 0, 0, 0]), 0)).await;
    assert!(matches!(err, Err(EnforcementError::InvalidCommand(_))));
}

#[tokio::test]
async fn reblock_purges_stale_ttl() {
    let ra = Box::new(RecordingApplier::new());
    let mut s = svc(ra);
    let target = ip([9, 9, 9, 7]);
    // Block with TTL, unblock (manual), block again with TTL.
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    s.enforce(unblock_cmd(target)).await.unwrap();
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    // Exactly ONE pending expiration for the IP (old one purged).
    // HashMap type-enforces <=1 per IP; assert the one it must hold.
    assert!(
        s.expirations.contains_key(&target),
        "re-block must keep its TTL"
    );
}

#[tokio::test]
async fn ttl_zero_block_has_no_expiration() {
    let mut s = svc(Box::new(RecordingApplier::new()));
    let target = ip([9, 9, 9, 6]);
    s.enforce(block_cmd(target, 0)).await.unwrap();
    assert!(!s.expirations.contains_key(&target));
    assert!(s.blocked_ips.contains(&target));
}

/// Item 14 regression: re-block must MOVE the ring card, not stack a
/// second one. Block with 1s TTL, immediately refresh to 3600s; after the
/// first deadline passes, the IP must still be blocked (the long TTL won).
/// A lazy/duplicate-card design would expire the stale 1s entry here.
#[tokio::test]
async fn reblock_moves_card_not_duplicates() {
    let mut s = svc(Box::new(RecordingApplier::new()));
    let target = ip([9, 9, 9, 5]);
    s.enforce(block_cmd(target, 1)).await.unwrap();
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    assert_eq!(s.expirations.len(), 1, "exactly one card pending");
    s.check_ring_invariant();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    s.expire_due().await;
    assert!(
        s.blocked_ips.contains(&target),
        "refreshed TTL must win — stale 1s card must not expire the IP"
    );
    // Clean up: manual unblock leaves no residue.
    s.enforce(unblock_cmd(target)).await.unwrap();
    assert!(s.expirations.is_empty() && s.buckets.is_empty());
}

/// Item 14: a short TTL actually fires through the bucket drain.
#[tokio::test]
async fn ring_expires_short_ttl() {
    let mut s = svc(Box::new(RecordingApplier::new()));
    let target = ip([9, 9, 9, 4]);
    s.enforce(block_cmd(target, 1)).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    s.expire_due().await;
    assert!(!s.blocked_ips.contains(&target), "TTL expiry must unblock");
    assert!(s.expirations.is_empty() && s.buckets.is_empty());
}

/// Dense-bucket surgery: swap-remove fixups must keep every remaining
/// card's (bucket, pos) exact. Churn several IPs across two buckets,
/// unblock the middle ones, then expire: only true-TTL entries unblock.
#[tokio::test]
async fn ring_positions_survive_detach_storm() {
    let mut s = svc(Box::new(RecordingApplier::new()));
    let a = ip([9, 9, 8, 1]);
    let b = ip([9, 9, 8, 2]);
    let c = ip([9, 9, 8, 3]);
    let d = ip([9, 9, 8, 4]);
    s.enforce(block_cmd(a, 3600)).await.unwrap();
    s.enforce(block_cmd(b, 3600)).await.unwrap(); // same bucket as a
    s.enforce(block_cmd(c, 1)).await.unwrap(); // short bucket
    s.enforce(block_cmd(d, 1)).await.unwrap(); // same short bucket as c
    s.enforce(unblock_cmd(a)).await.unwrap(); // detach front of long bucket
    s.enforce(unblock_cmd(c)).await.unwrap(); // detach front of short bucket
    s.check_ring_invariant();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    s.expire_due().await;
    assert!(s.blocked_ips.contains(&b), "long TTL untouched by drains");
    assert!(!s.blocked_ips.contains(&d), "short TTL fired");
    assert_eq!(s.expirations.len(), 1);
    s.check_ring_invariant();
}

/// F-55/R3: startup purge removes pre-guard self-blocks (protected set)
/// from the authoritative store while leaving attacker entries untouched.
#[tokio::test]
async fn startup_purge_removes_protected_self_blocks() {
    let store = Arc::new(Store::new(16));
    store
        .traffic
        .ram_limit_mb
        .store(512, std::sync::atomic::Ordering::Relaxed);
    let self_ip: IpAddr = "10.200.0.1".parse().unwrap();
    let attacker = ip([10, 200, 0, 2]);
    let mut s = EnforcementService::new(
        store.clone(),
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    )
    .with_protected_ips(vec![self_ip]);
    // F-01: the live enforce path now REJECTS blocks for protected targets,
    // so seed the pre-guard store state directly (as a detection-era record
    // would exist before this guard landed).
    assert!(s.store.update_block_state(
        self_ip,
        BlockState::Blocked {
            reason: ramshield_types::BlockReason::ManualBlock,
            since_ns: 0,
        },
        512 * 1024 * 1024,
    ));
    s.enforce(block_cmd(attacker, 300)).await.unwrap();
    assert!(
        s.store.get(&self_ip).is_some(),
        "precondition: self-block persisted"
    );
    assert!(
        s.store.get(&attacker).is_some(),
        "precondition: attacker block persisted"
    );

    let expected = s.purge_protected_self_blocks();
    assert!(
        expected.contains(&attacker),
        "attacker entry must survive the purge"
    );
    assert!(
        !expected.contains(&self_ip),
        "protected self-block must be excluded from the projection list"
    );
    assert!(
        matches!(
            s.store.get(&self_ip),
            Some(Value::IpRecord(r)) if r.block_state == BlockState::Clean
        ),
        "R-3: blocked index + state purged (unblock semantics keep the record with Clean state)"
    );
    assert!(
        s.store.get(&attacker).is_some(),
        "attacker store record untouched"
    );
}

/// F-01: the LIVE enforce path must reject a Block for the node's own or
/// configured protected address — same predicate the WAL replay guard uses.
/// A mesh peer signing a Block for the management IP would otherwise arm the
/// XDP map and cut the control plane (console-only recovery).
#[tokio::test]
async fn enforce_rejects_block_for_protected_address() {
    let store = Arc::new(Store::new(16));
    store
        .traffic
        .ram_limit_mb
        .store(512, std::sync::atomic::Ordering::Relaxed);
    let self_ip: IpAddr = "10.200.0.1".parse().unwrap();
    let mut s = EnforcementService::new(
        store,
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    )
    .with_protected_ips(vec![self_ip]);
    // own IP (configured protected)
    let res = s.enforce(block_cmd(self_ip, 300)).await;
    assert!(
        matches!(&res, Err(EnforcementError::InvalidCommand(m)) if m.contains("protected")),
        "live Block for protected IP must be rejected, got {res:?}"
    );
    // loopback (protected by predicate even with empty configured set)
    let res = s
        .enforce(block_cmd(IpAddr::from([127, 0, 0, 1]), 300))
        .await;
    assert!(res.is_err(), "live Block for loopback must be rejected");
    // the XDP map must be unchanged: no block was applied
    assert!(
        !s.blocked_ips.contains(&self_ip),
        "protected IP must not enter the blocked set"
    );
    // Unblock is the recovery action and stays allowed
    let _ = s.enforce(unblock_cmd(self_ip)).await;
}

/// Round-2 review (deepseek + glm53flash): the predicate must also honor the
/// boot-time protected floor — a config hot-reload that drops an interface IP
/// must not let that IP be blocked. Seeds the floor with an address absent
/// from the configured list (positive control: a non-protected Block still
/// passes the guard and reaches the applier).
#[tokio::test]
async fn enforce_rejects_block_for_floor_protected_address() {
    // ponytail: floor is process-global (OnceLock) — pick an IP outside every
    // other test's CIDR range (192.0.2.0/24, 198.51.100.0/24, 203.0.113.x are
    // in use) or the seeded floor flips unrelated parallel tests.
    let floor_ip: IpAddr = "198.18.123.4".parse().unwrap();
    ramshield_types::set_protected_floor(vec![floor_ip]);
    let store = Arc::new(Store::new(16));
    store
        .traffic
        .ram_limit_mb
        .store(512, std::sync::atomic::Ordering::Relaxed);
    let mut s = EnforcementService::new(
        store,
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    )
    .with_protected_ips(vec!["10.200.0.1".parse().unwrap()]);
    // floor-seeded IP, absent from the configured list -> still rejected
    let res = s.enforce(block_cmd(floor_ip, 300)).await;
    assert!(
        matches!(&res, Err(EnforcementError::InvalidCommand(m)) if m.contains("protected")),
        "live Block for floor-protected IP must be rejected, got {res:?}"
    );
    // positive control: an ordinary address passes the guard
    let victim: IpAddr = "203.0.113.9".parse().unwrap();
    let res = s.enforce(block_cmd(victim, 300)).await;
    assert!(
        res.is_ok(),
        "non-protected Block must pass the guard, got {res:?}"
    );
}

/// Round-2 review (glm53flash): the live BlockCidr guard needs its own test —
/// a prefix covering a protected host must be rejected on the live path too.
#[tokio::test]
async fn enforce_rejects_block_cidr_covering_protected() {
    let store = Arc::new(Store::new(16));
    store
        .traffic
        .ram_limit_mb
        .store(512, std::sync::atomic::Ordering::Relaxed);
    let protected: IpAddr = "10.200.0.1".parse().unwrap();
    let mut s = EnforcementService::new(
        store,
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    )
    .with_protected_ips(vec![protected]);
    let mut cmd = block_cmd("203.0.113.50".parse().unwrap(), 300);
    cmd.cidr = Some("10.200.0.0/24".parse().unwrap());
    let res = s.enforce(cmd).await;
    assert!(
        matches!(&res, Err(EnforcementError::InvalidCommand(m)) if m.contains("protected")),
        "live BlockCidr covering a protected host must be rejected, got {res:?}"
    );
}

/// Chat review batch 1 (hive b351dc54): the b050411b guard inside
/// `restore_cidr_blocks` must fire when the fn is called DIRECTLY — not only
/// through the replay wrapper. 127.0.0.0/8 covers loopback (static-classes arm
/// fires even with an empty configured list and unseeded floor); an unrelated
/// /24 must still restore, so the guard does not over-fire on no-protected-host
/// configs. (Chat proposed 0.0.0.0/8 — refuted by probe: /8 pins the first
/// octet, so 0.0.0.0/8 does NOT contain 127.0.0.1.)
#[test]
fn restore_cidr_blocks_direct_guard() {
    let store = Arc::new(Store::new(16));
    store
        .traffic
        .ram_limit_mb
        .store(512, std::sync::atomic::Ordering::Relaxed);
    let mut s = EnforcementService::new(
        store,
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    );
    // deliberately empty protected list: the static-classes arm of the guard
    // must carry this alone
    s.restore_cidr_blocks([("127.0.0.0/8".parse().unwrap(), 0u64)]);
    let loopback_all: IpNetwork = "127.0.0.0/8".parse().unwrap();
    assert!(
        !s.store.active_cidrs.contains_key(&loopback_all),
        "restore must not arm the loopback prefix (direct call)"
    );
    let unrelated: IpNetwork = "198.51.100.0/24".parse().unwrap();
    s.restore_cidr_blocks([(unrelated, 0u64)]);
    assert!(
        s.store.active_cidrs.contains_key(&unrelated),
        "unrelated CIDR must still restore (guard must not over-fire)"
    );
}

/// F-04: WAL CIDR replay must not restore prefixes covering loopback or the
/// configured protected set — a 0.0.0.0/8 self-block in the WAL would
/// otherwise re-cut the control plane on every boot.
#[test]
fn replay_wal_cidrs_skips_protected() {
    let dir = std::env::temp_dir().join(format!("rs_replay_cidr_protected_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let wal = Wal::open(
        dir.to_str().unwrap(),
        false,
        ramshield_types::Durability::None,
        64 * 1024 * 1024,
        0,
    )
    .unwrap();
    let protected: IpAddr = "10.200.0.1".parse().unwrap();
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    wal.append(&WalEntry::BlockCidr {
        // covers the protected host 10.200.0.1 — exercises the filter branch
        cidr: "10.0.0.0/8".parse().unwrap(),
        reason: "test".into(),
        ttl_secs: None,
        ts_ns: now_ns,
    })
    .unwrap();
    wal.append(&WalEntry::BlockCidr {
        cidr: "198.51.100.0/24".parse().unwrap(),
        reason: "test".into(),
        ttl_secs: None,
        ts_ns: now_ns,
    })
    .unwrap();
    // append buffers in memory; close + reopen so replay() sees the records
    drop(wal);
    let wal = Wal::open(
        dir.to_str().unwrap(),
        false,
        ramshield_types::Durability::None,
        64 * 1024 * 1024,
        0,
    )
    .unwrap();
    let (restored, final_cidrs) =
        replay_wal_cidrs_seeded(&wal, 0, std::collections::HashMap::new(), &[protected]).unwrap();
    assert!(
        !final_cidrs.contains(&"10.0.0.0/8".parse().unwrap()),
        "the covering prefix must be filtered, got {final_cidrs:?}"
    );
    assert!(
        !final_cidrs.iter().any(|c| c.contains(protected)),
        "no restored CIDR may cover a protected address, got {final_cidrs:?}"
    );
    assert!(
        restored
            .iter()
            .any(|(c, _)| *c == "198.51.100.0/24".parse().unwrap()),
        "unrelated CIDR must still restore"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F-55/R3-1 replay test: a WAL block on a protected address must be
/// purged from the store and never restored (no resurrection at next boot).
#[test]
fn replay_wal_skips_protected_ips() {
    let dir = std::env::temp_dir().join(format!("rs_replay_protected_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let wal = Wal::open(
        dir.to_str().unwrap(),
        false,
        ramshield_types::Durability::None,
        64 * 1024 * 1024,
        0,
    )
    .unwrap();
    let protected: IpAddr = "10.200.0.1".parse().unwrap();
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    wal.append(&WalEntry::BlockIp {
        ip: protected.to_string(),
        reason: "high_rps".into(),
        ttl_secs: Some(3600),
        ts_ns: now_ns,
    })
    .unwrap();
    wal.append(&WalEntry::BlockIp {
        ip: "10.200.0.2".into(),
        reason: "high_rps".into(),
        ttl_secs: Some(3600),
        ts_ns: now_ns,
    })
    .unwrap();
    drop(wal);

    let store = Arc::new(Store::new(16));
    let wal = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    );
    let restored = replay_wal_into_store_seeded_protected(
        &store,
        &wal,
        0,
        std::collections::HashMap::new(),
        &[protected],
    )
    .unwrap();
    let blocked: std::collections::HashSet<IpAddr> =
        store.get_all_blocked_ips().into_iter().collect();
    assert!(
        !blocked.contains(&protected),
        "protected self-block must not resurrect from replay"
    );
    assert!(
        blocked.contains(&"10.200.0.2".parse().unwrap()),
        "attacker entry must restore normally"
    );
    assert_eq!(restored.len(), 1, "only the attacker TTL is re-armed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn storage_blocked_before_dataplane() {
    // If the dataplane errors, storage must STILL hold the block (fail-open
    // kernel, fail-closed state).
    let store = Arc::new(Store::new(16));
    store.traffic.ram_limit_mb.store(512, Ordering::Relaxed);
    let mut s = EnforcementService::new(
        store.clone(),
        Arc::new(Metrics::new()),
        Box::new(FailingApplier),
        Arc::new(AtomicBool::new(false)),
    );
    let target = ip([9, 9, 9, 5]);
    let res = s.enforce(block_cmd(target, 0)).await.unwrap();
    assert!(
        !res.xdp_applied,
        "xdp_applied must be false on dataplane failure"
    );
    let rec = store.get(&target).expect("record must exist");
    match rec {
        Value::IpRecord(r) => assert!(matches!(r.block_state, BlockState::Blocked { .. })),
        _ => panic!("wrong value type"),
    }
    assert!(s.blocked_ips.contains(&target));
}

#[tokio::test]
async fn wal_first_sets_lsn_and_survives_replay() {
    let dir = std::env::temp_dir().join(format!("rs_enf_wal_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = svc_with_wal(Box::new(RecordingApplier::new()), dir.to_str().unwrap());
    let target = ip([9, 9, 9, 4]);
    let r1 = s.enforce(block_cmd(target, 60)).await.unwrap();
    let lsn1 = r1.wal_lsn.expect("WAL attached ⇒ lsn set");
    assert!(lsn1 >= 1, "LSN base is 1 (0 reserved)");
    let r2 = s.enforce(unblock_cmd(target)).await.unwrap();
    let lsn2 = r2.wal_lsn.expect("unblock also journaled");
    assert!(lsn2 > lsn1, "LSN monotonic");

    drop(s);
    // Replay proves both decisions are durable.
    let entries = ramshield_storage::wal::Wal::replay_dir(dir.to_str().unwrap()).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(matches!(entries[0], WalEntry::BlockIp { .. }));
    assert!(matches!(entries[1], WalEntry::UnblockIp { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Crash-recovery contract: block → "restart" (fresh store) → replay
/// restores the block into the store so XDP reconcile re-arms it.
#[tokio::test]
async fn replay_restores_block_into_fresh_store() {
    let dir = std::env::temp_dir().join(format!("rs_wal_recov_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let mut s = svc_with_wal(Box::new(RecordingApplier::new()), dir.to_str().unwrap());
    let target = ip([10, 77, 0, 5]);
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    drop(s);

    // "Restart": empty store, same WAL dir.
    let fresh = Arc::new(Store::new(16));
    let wal = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    );
    let restored = replay_wal_into_store(&fresh, &wal, 0).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].1, 3600, "restored block must carry full TTL");
    match fresh.get(&target) {
        Some(Value::IpRecord(r)) => assert!(
            matches!(r.block_state, BlockState::Blocked { .. }),
            "replay must restore Blocked state"
        ),
        other => panic!("expected IpRecord after replay, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Unblock cancels a prior block across the restart boundary.
#[tokio::test]
async fn replay_unblock_cancels_block() {
    let dir = std::env::temp_dir().join(format!("rs_wal_cancel_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let mut s = svc_with_wal(Box::new(RecordingApplier::new()), dir.to_str().unwrap());
    let target = ip([10, 78, 0, 6]);
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    s.enforce(unblock_cmd(target)).await.unwrap();
    drop(s);

    let fresh = Arc::new(Store::new(16));
    let wal = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    );
    assert_eq!(replay_wal_into_store(&fresh, &wal, 0).unwrap().len(), 0);
    assert!(fresh.get(&target).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Expired TTL blocks are not resurrected on restart.
#[tokio::test]
async fn replay_skips_expired_ttl_blocks() {
    let dir = std::env::temp_dir().join(format!("rs_wal_ttl_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Hand-write an ancient block entry with ttl=1s.
    let wal = Wal::open(
        dir.to_str().unwrap(),
        false,
        ramshield_types::Durability::None,
        64 * 1024 * 1024,
        0,
    )
    .unwrap();
    wal.append(&WalEntry::BlockIp {
        ip: "10.79.0.7".into(),
        reason: "high_rps".into(),
        ttl_secs: Some(1),
        ts_ns: 1, // epoch + 1ns — long expired
    })
    .unwrap();
    drop(wal);

    let fresh = Arc::new(Store::new(16));
    let wal2 = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    );
    assert_eq!(replay_wal_into_store(&fresh, &wal2, 0).unwrap().len(), 0);
    assert!(
        fresh.get(&"10.79.0.7".parse().unwrap()).is_none(),
        "expired block must not resurrect"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P1-4: replay returns remaining TTLs; restore_expirations re-arms the
/// ring so a restored block actually expires (previously: forever).
#[tokio::test]
async fn replay_then_restore_expirations_arms_ring() {
    let dir = std::env::temp_dir().join(format!("rs_wal_ream_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut s = svc_with_wal(Box::new(RecordingApplier::new()), dir.to_str().unwrap());
    let target = ip([10, 80, 0, 9]);
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    drop(s);

    let fresh = Arc::new(Store::new(16));
    let wal = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    );
    let pairs = replay_wal_into_store(&fresh, &wal, 0).unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].1, 3600, "block written seconds ago keeps full TTL");

    // New service instance (empty ring) restores + re-arms.
    let mut s2 = EnforcementService::new(
        fresh,
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    );
    s2.restore_expirations(pairs);
    assert!(
        s2.expirations.contains_key(&target),
        "restored block must be scheduled in the TTL ring"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cidr_block_registers_then_unblock_clears_shared_set() {
    // The shared set is the one clock: the actor writes it on BlockCidr
    // and clears it on UnblockCidr, and check_ip reads it. A member host
    // has no IpRecord, so this set is the only place the block exists.
    let store = Arc::new(Store::new(16));
    store.traffic.ram_limit_mb.store(512, Ordering::Relaxed);
    let mut s = EnforcementService::new(
        store.clone(),
        Arc::new(Metrics::new()),
        Box::new(RecordingApplier::new()),
        Arc::new(AtomicBool::new(false)),
    );
    let net = IpNetwork::new("198.51.100.0".parse().unwrap(), 24).unwrap();
    let member: IpAddr = "198.51.100.42".parse().unwrap();

    let mut block = block_cmd(net.addr(), 600);
    block.cidr = Some(net);
    s.enforce(block).await.unwrap();

    assert_eq!(
        store.is_blocked_by_cidr(&member),
        Some(net),
        "block must register in the shared set the query reads"
    );
    assert!(store.get(&member).is_none(), "no per-member IpRecord");
    // CIDR block must modify CIDR state only — the representative IP is
    // not an independent target: no IpRecord, no explicit block entry, no
    // IP TTL card for net.addr.
    assert!(store.get(&net.addr()).is_none());
    assert!(!s.blocked_ips.contains(&net.addr()));
    assert!(!s.expirations.contains_key(&net.addr()));
    assert!(s.cidr_expirations.contains_key(&net));

    let mut unblock = unblock_cmd(net.addr());
    unblock.cidr = Some(net);
    s.enforce(unblock).await.unwrap();

    assert!(
        store.is_blocked_by_cidr(&member).is_none(),
        "unblock must clear the shared set"
    );
    // CIDR unblock clears the CIDR domain only; the representative IP
    // state stays exactly as it was (untouched).
    assert!(store.get(&net.addr()).is_none());
    assert!(!s.blocked_ips.contains(&net.addr()));
    assert!(!s.expirations.contains_key(&net.addr()));
    assert!(!s.cidr_expirations.contains_key(&net));
}

/// Interaction regression: an explicit IP block inside a CIDR prefix must
/// survive a CIDR unblock. The CIDR unblock releases the prefix domain
/// only — it is NOT an unblock of `net.addr` as an independent IP.
#[tokio::test]
async fn explicit_ip_block_survives_cidr_unblock() {
    let net = IpNetwork::new("198.51.100.0".parse().unwrap(), 24).unwrap();
    let ip0: IpAddr = "198.51.100.42".parse().unwrap();
    let mut s = svc(Box::new(RecordingApplier::new()));

    s.enforce(block_cmd(ip0, 0)).await.unwrap();
    s.enforce(block_cidr_command(net, 0)).await.unwrap();
    s.enforce(unblock_cidr_command(net)).await.unwrap();

    assert!(
        s.blocked_ips.contains(&ip0),
        "explicit IP block must survive a CIDR unblock"
    );
    match s.store.get(&ip0).unwrap() {
        Value::IpRecord(r) => assert!(
            matches!(r.block_state, BlockState::Blocked { .. }),
            "explicit IP block_state must survive a CIDR unblock"
        ),
        _ => panic!("expected IP record"),
    }
    assert!(
        !s.store.active_cidrs.contains_key(&net),
        "CIDR unblock must clear the prefix"
    );
}

/// P5 case 2/3: WAL committed, then replay twice is safe (no double-apply).
#[tokio::test]
async fn replay_twice_is_idempotent() {
    let dir = std::env::temp_dir().join(format!("rs_wal_idemp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = svc_with_wal(Box::new(RecordingApplier::new()), dir.to_str().unwrap());
    let target = ip([10, 91, 0, 2]);
    s.enforce(block_cmd(target, 3600)).await.unwrap();
    drop(s);

    let wal = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .unwrap(),
    );
    let a = Arc::new(Store::new(16));
    let first = replay_wal_into_store(&a, &wal, 0).unwrap();
    let second = replay_wal_into_store(&a, &wal, 0).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(first[0].0, second[0].0);
    let _ = std::fs::remove_dir_all(&dir);
}

struct MapApplier {
    blocked: std::collections::HashSet<IpAddr>,
    cidrs: std::collections::HashSet<IpNetwork>,
}
impl MapApplier {
    fn new() -> Self {
        Self {
            blocked: Default::default(),
            cidrs: Default::default(),
        }
    }
}
#[async_trait::async_trait]
impl XdpApplier for MapApplier {
    fn apply_block(&mut self, ip: IpAddr, _: Uuid, _: u64) -> Result<(), EnforcementError> {
        self.blocked.insert(ip);
        Ok(())
    }
    fn apply_unblock(&mut self, ip: IpAddr, _: Uuid) -> Result<(), EnforcementError> {
        self.blocked.remove(&ip);
        Ok(())
    }
    fn apply_cidr_block(&mut self, n: IpNetwork, _: Uuid, _: u64) -> Result<(), EnforcementError> {
        self.cidrs.insert(n);
        Ok(())
    }
    fn apply_cidr_unblock(&mut self, n: IpNetwork, _: Uuid) -> Result<(), EnforcementError> {
        self.cidrs.remove(&n);
        Ok(())
    }
    fn reconcile(
        &mut self,
        expected: &[IpAddr],
        expected_cidrs: &[IpNetwork],
        _expected_ttl: &std::collections::HashMap<IpAddr, Option<u64>>,
    ) -> Result<ReconciliationState, EnforcementError> {
        let want: std::collections::HashSet<_> = expected.iter().copied().collect();
        let stale: Vec<_> = self.blocked.difference(&want).copied().collect();
        let missing: Vec<_> = want.difference(&self.blocked).copied().collect();
        for ip in &stale {
            self.blocked.remove(ip);
        }
        for ip in &missing {
            self.blocked.insert(*ip);
        }
        let want_c: std::collections::HashSet<_> = expected_cidrs.iter().copied().collect();
        let stale_c: Vec<_> = self.cidrs.difference(&want_c).copied().collect();
        let missing_c: Vec<_> = want_c.difference(&self.cidrs).copied().collect();
        for c in &stale_c {
            self.cidrs.remove(c);
        }
        for c in &missing_c {
            self.cidrs.insert(*c);
        }
        Ok(ReconciliationState {
            last_wal_lsn: 0,
            pending_blocks: missing,
            pending_unblocks: stale.clone(),
            evicted_count: stale.len() as u64,
        })
    }
    fn configure_trusted_overlay(&mut self, _cidrs: &[IpNetwork]) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn configure_autonomous(
        &mut self,
        _enabled: bool,
        _syn_pps_per_cpu: u64,
        _udp_pps_per_cpu: u64,
        _packet_pps_per_cpu: u64,
        _window_ms: u64,
    ) -> Result<(), EnforcementError> {
        Ok(())
    }
}

#[tokio::test]
async fn reconcile_repairs_missing_and_stale_ip() {
    let mut a = MapApplier::new();
    let live = ip([10, 1, 0, 1]);
    let stale_ip = ip([10, 1, 0, 2]);
    a.blocked.insert(stale_ip);
    a.reconcile(&[live], &[], &std::collections::HashMap::new())
        .unwrap();
    assert!(a.blocked.contains(&live));
    assert!(!a.blocked.contains(&stale_ip));
}

#[tokio::test]
async fn reconcile_repairs_missing_and_stale_cidr() {
    let mut a = MapApplier::new();
    let live = IpNetwork::new("198.51.100.0".parse().unwrap(), 24).unwrap();
    let stale_c = IpNetwork::new("203.0.113.0".parse().unwrap(), 24).unwrap();
    a.cidrs.insert(stale_c);
    a.reconcile(&[], &[live], &std::collections::HashMap::new())
        .unwrap();
    assert!(a.cidrs.contains(&live));
    assert!(!a.cidrs.contains(&stale_c));
}

/// A-017: in-memory XDP applier with hard map capacity (kernel map full).
struct BoundedMapApplier {
    cap: usize,
    blocked: std::collections::HashSet<IpAddr>,
    cidrs: std::collections::HashSet<IpNetwork>,
    /// Simulate "map wiped" (e.g. program reload / map recreate).
    lost: bool,
    /// Fail after this many successful applies (partial install).
    fail_after: Option<usize>,
    applies: usize,
}

impl BoundedMapApplier {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            blocked: Default::default(),
            cidrs: Default::default(),
            lost: false,
            fail_after: None,
            applies: 0,
        }
    }

    fn simulate_map_loss(&mut self) {
        self.blocked.clear();
        self.cidrs.clear();
        self.lost = true;
    }
}

#[async_trait::async_trait]
impl XdpApplier for BoundedMapApplier {
    fn apply_block(&mut self, ip: IpAddr, _: Uuid, _: u64) -> Result<(), EnforcementError> {
        if self.fail_after.is_some_and(|n| self.applies >= n) {
            return Err(EnforcementError::Xdp("partial install failed".into()));
        }
        if !self.blocked.contains(&ip) && self.blocked.len() >= self.cap {
            return Err(EnforcementError::Xdp(format!(
                "BLOCKLIST capacity full ({})",
                self.cap
            )));
        }
        self.blocked.insert(ip);
        self.applies += 1;
        self.lost = false;
        Ok(())
    }
    fn apply_unblock(&mut self, ip: IpAddr, _: Uuid) -> Result<(), EnforcementError> {
        self.blocked.remove(&ip);
        Ok(())
    }
    fn apply_cidr_block(&mut self, n: IpNetwork, _: Uuid, _: u64) -> Result<(), EnforcementError> {
        if !self.cidrs.contains(&n) && self.cidrs.len() >= self.cap {
            return Err(EnforcementError::Xdp(format!(
                "BLOCKCIDR capacity full ({})",
                self.cap
            )));
        }
        self.cidrs.insert(n);
        Ok(())
    }
    fn apply_cidr_unblock(&mut self, n: IpNetwork, _: Uuid) -> Result<(), EnforcementError> {
        self.cidrs.remove(&n);
        Ok(())
    }
    fn reconcile(
        &mut self,
        expected: &[IpAddr],
        expected_cidrs: &[IpNetwork],
        _expected_ttl: &std::collections::HashMap<IpAddr, Option<u64>>,
    ) -> Result<ReconciliationState, EnforcementError> {
        // After map loss, treat as empty kernel view and rebuild from expected.
        if self.lost {
            self.blocked.clear();
            self.cidrs.clear();
            self.lost = false;
        }
        let want: std::collections::HashSet<_> = expected.iter().copied().collect();
        let stale: Vec<_> = self.blocked.difference(&want).copied().collect();
        let missing: Vec<_> = want.difference(&self.blocked).copied().collect();
        if self.blocked.len() - stale.len() + missing.len() > self.cap {
            return Err(EnforcementError::Xdp(
                "reconcile exceeds map capacity".into(),
            ));
        }
        for ip in &stale {
            self.blocked.remove(ip);
        }
        for ip in &missing {
            self.blocked.insert(*ip);
        }
        let want_c: std::collections::HashSet<_> = expected_cidrs.iter().copied().collect();
        let stale_c: Vec<_> = self.cidrs.difference(&want_c).copied().collect();
        let missing_c: Vec<_> = want_c.difference(&self.cidrs).copied().collect();
        for c in &stale_c {
            self.cidrs.remove(c);
        }
        for c in &missing_c {
            self.cidrs.insert(*c);
        }
        Ok(ReconciliationState {
            last_wal_lsn: 0,
            pending_blocks: missing,
            pending_unblocks: stale,
            evicted_count: stale_c.len() as u64,
        })
    }
    fn configure_trusted_overlay(&mut self, _: &[IpNetwork]) -> Result<(), EnforcementError> {
        Ok(())
    }
    fn configure_autonomous(
        &mut self,
        _: bool,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<(), EnforcementError> {
        Ok(())
    }
}

#[test]
fn bounded_map_capacity_rejects_new_blocks() {
    let mut a = BoundedMapApplier::new(2);
    let a1 = ip([10, 0, 0, 1]);
    let a2 = ip([10, 0, 0, 2]);
    let a3 = ip([10, 0, 0, 3]);
    assert!(a.apply_block(a1, Uuid::nil(), 60).is_ok());
    assert!(a.apply_block(a2, Uuid::nil(), 60).is_ok());
    let err = a.apply_block(a3, Uuid::nil(), 60).unwrap_err();
    assert!(
        format!("{err:?}").contains("capacity"),
        "expected capacity error, got {err:?}"
    );
    assert!(!a.blocked.contains(&a3));
}

#[test]
fn reconcile_after_map_loss_restores_ipv4_ipv6_and_cidr() {
    let mut a = BoundedMapApplier::new(16);
    let v4 = ip([198, 51, 100, 7]);
    let v6: IpAddr = "2001:db8::7".parse().unwrap();
    let cidr = IpNetwork::new("203.0.113.0".parse().unwrap(), 24).unwrap();
    a.apply_block(v4, Uuid::nil(), 0).unwrap();
    a.apply_block(v6, Uuid::nil(), 0).unwrap();
    a.apply_cidr_block(cidr, Uuid::nil(), 0).unwrap();
    a.simulate_map_loss();
    assert!(a.blocked.is_empty());
    let st = a
        .reconcile(&[v4, v6], &[cidr], &std::collections::HashMap::new())
        .unwrap();
    assert!(a.blocked.contains(&v4));
    assert!(a.blocked.contains(&v6));
    assert!(a.cidrs.contains(&cidr));
    assert_eq!(st.pending_blocks.len(), 2);
}

#[test]
fn partial_install_failure_does_not_commit_failed_ip() {
    let mut a = BoundedMapApplier::new(8);
    a.fail_after = Some(1);
    let ok_ip = ip([10, 1, 0, 1]);
    let fail_ip = ip([10, 1, 0, 2]);
    assert!(a.apply_block(ok_ip, Uuid::nil(), 30).is_ok());
    assert!(a.apply_block(fail_ip, Uuid::nil(), 30).is_err());
    assert!(a.blocked.contains(&ok_ip));
    assert!(!a.blocked.contains(&fail_ip));
}

#[test]
fn stub_xdp_is_explicit_no_kernel_side_effects() {
    // --no-xdp / unsupported env: Stub accepts calls but never tracks state.
    let mut s = StubXdpApplier::<false>;
    let ip = ip([8, 8, 8, 8]);
    s.apply_block(ip, Uuid::nil(), 10).unwrap();
    let st = s
        .reconcile(&[ip], &[], &std::collections::HashMap::new())
        .unwrap();
    assert!(st.pending_blocks.is_empty());
    assert_eq!(st.evicted_count, 0);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]
    #[test]
    fn sequence_invariant(ops in proptest::collection::vec(
        (proptest::arbitrary::any::<u8>(), proptest::bool::ANY, proptest::option::of(1u64..100)),
        1..64
    )) {
        use proptest::prop_assert;
        proptest::prop_assume!(!ops.is_empty());
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async move {
            let mut s = svc(Box::new(RecordingApplier::new()));
            for (seed, is_block, ttl) in ops {
                let target = ip([10, 0, seed / 2, seed]);
                if is_block {
                    let ttl = ttl.unwrap_or(0);
                    let r = s.enforce(block_cmd(target, ttl)).await.unwrap();
                    prop_assert!(r.committed);
                    prop_assert!(s.blocked_ips.contains(&target));
                } else {
                    let _ = s.enforce(unblock_cmd(target)).await.unwrap();
                    prop_assert!(!s.blocked_ips.contains(&target));
                    prop_assert!(!s.expirations.contains_key(&target),
                        "unblock must purge TTL entry");
                }
                // Global invariant: expirations never exceed blocked set size.
                prop_assert!(s.expirations.len() <= s.blocked_ips.len());
            }
            Ok(())
        })?;
    }
}

#[cfg(test)]
#[cfg(not(feature = "mesh"))]
mod send_assert {
    use super::*;
    fn assert_send<T: Send>() {}
    #[test]
    fn run_send() {
        fn fut_is_send<F: Send>(_f: F) {}
        let store = Arc::new(Store::new(16));
        store
            .traffic
            .ram_limit_mb
            .store(512, std::sync::atomic::Ordering::Relaxed);
        let svc = EnforcementService::new(
            store,
            Arc::new(Metrics::new()),
            Box::new(RecordingApplier::new()),
            Arc::new(AtomicBool::new(false)),
        );
        let (_, rx) = mpsc::channel(1);
        fut_is_send(svc.run(rx));
        // Also assert the struct itself is Send
        assert_send::<EnforcementService>();
    }
}

/// The LOCAL enforcement path must make its WAL record durable before the
/// decision is merged into the CRDT and projected onto the store and the XDP
/// map.
///
/// The mesh path has always done this: `append_mesh_wal` syncs the record
/// before the CRDT merge, so a crash can never leave the CRDT ahead of the
/// durable log. The local path did not — it appended and merged
/// immediately, so under any durability mode that does not fsync on append
/// (`GroupCommit`, `Flush`, `None`) the CRDT, the store and the XDP map could
/// all be ahead of the log. Recovery rebuilds the CRDT and the store FROM the
/// log, so a crash in that window silently drops the block: the operator was
/// told the block was applied, the data plane was enforcing it, and after the
/// restart it was gone.
///
/// `GroupCommit` is the mode under test because it is the one that batches:
/// the append itself does not fsync, so only an explicit sync can make the
/// record durable.
/// F-02: a multi-dot unblock is ONE durability unit — one record carrying
/// every dot. Per-dot records made it N independent commits, so a mid-loop
/// failure left a durable partial unblock the caller was told failed.
#[cfg(feature = "mesh")]
#[tokio::test]
async fn multi_dot_unblock_is_a_single_wal_record() {
    let dir =
        std::env::temp_dir().join(format!("rs_enf_batch_{}_{}", std::process::id(), "partial"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let wal = Arc::new(
        Wal::open(
            dir.to_str().expect("dir"),
            false,
            ramshield_types::Durability::None,
            64,
            0,
        )
        .expect("wal"),
    );
    let mesh = Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(7));
    let mut s = svc(Box::new(RecordingApplier::new()))
        .with_wal(Arc::clone(&wal))
        .with_mesh_blocklist(Arc::clone(&mesh));

    // One successful append so a segment exists to rotate into.
    let first: IpAddr = "203.0.113.20".parse().expect("ip");
    s.enforce(block_cmd(first, 60)).await.expect("first block");
    let durable_before = wal.durable_lsn();

    // Three observed dots for the unblock target.
    let target: IpAddr = "203.0.113.21".parse().expect("ip");
    for (node, counter) in [(11u32, 1u64), (12, 1), (13, 1)] {
        mesh.merge_delta(&ramshield_mesh::aworset::ClusterBlockDelta {
            ip: target,
            dot: ramshield_mesh::aworset::ClusterDot {
                node_id: node,
                incarnation: Uuid::new_v4(),
                counter,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 0,
            attestation: None,
        });
    }

    s.enforce(unblock_cmd(target)).await.expect("unblock");

    // The invariant is atomicity, not the LSN: the batch record must carry
    // either none or all three dots.
    let batch_records: Vec<usize> = wal
        .replay()
        .expect("replay")
        .into_iter()
        .filter_map(|entry| match entry {
            WalEntry::MeshUnblockBatch { ip, dots, .. } if ip == target.to_string() => {
                Some(dots.len())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        batch_records,
        vec![3],
        "a multi-dot unblock must be ONE record carrying all dots          (durable {} -> {})",
        durable_before,
        wal.durable_lsn()
    );
    // All three dots are tombstoned, and replay rebuilds the same state.
    assert_eq!(
        mesh.export_snapshot()
            .unblocks
            .iter()
            .filter(|d| d.ip == target)
            .count(),
        3
    );
}

/// F-03: an unblock with no observed dot still mutates the store, so it
/// still needs a durable record. The mesh branch used to journal nothing.
#[cfg(feature = "mesh")]
#[tokio::test]
async fn empty_dot_unblock_still_writes_a_wal_record() {
    let dir = std::env::temp_dir().join(format!("rs_enf_empty_{}_{}", std::process::id(), "dots"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let wal = Arc::new(
        Wal::open(
            dir.to_str().expect("dir"),
            false,
            ramshield_types::Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .expect("wal"),
    );
    let mesh = Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(7));
    let mut s = svc(Box::new(RecordingApplier::new()))
        .with_wal(Arc::clone(&wal))
        .with_mesh_blocklist(Arc::clone(&mesh));

    let target: IpAddr = "203.0.113.30".parse().expect("ip");
    s.enforce(unblock_cmd(target)).await.expect("unblock");

    assert!(
        wal.durable_lsn() >= 1,
        "an unblock that mutated the store left no durable record"
    );
    assert_eq!(mesh.export_snapshot().unblocks.len(), 0);
}

#[tokio::test]
async fn local_enforce_makes_its_wal_record_durable_before_merging() {
    // A unique directory per test, in the system temp dir. The enforcement
    // crate has no `tempfile` dev-dependency; the other tests in this module
    // use the same convention.
    let dir = std::env::temp_dir().join(format!(
        "rs_enf_durable_{}_{}",
        std::process::id(),
        "group_commit"
    ));
    std::fs::create_dir_all(&dir).expect("create dir");
    let wal = Arc::new(
        Wal::open(
            dir.to_str().expect("dir"),
            false,
            ramshield_types::Durability::GroupCommit,
            64 * 1024 * 1024,
            0,
        )
        .expect("wal"),
    );
    let mut s = svc(Box::new(RecordingApplier::new())).with_wal(Arc::clone(&wal));

    // TWO blocks. Under `GroupCommit` the first append happens with the
    // window already due, so it fsyncs on its own. The SECOND append lands
    // inside the group-commit window, so only an explicit sync can make it
    // durable — which is exactly the case the local path was missing.
    let first: IpAddr = "203.0.113.9".parse().expect("ip");
    let second: IpAddr = "203.0.113.10".parse().expect("ip");
    s.enforce(block_cmd(first, 60)).await.expect("enforce");
    s.enforce(block_cmd(second, 60)).await.expect("enforce");

    assert!(
        wal.durable_lsn() >= 2,
        "both blocks' WAL records must be durable once enforce() returns, \
         durable_lsn={}",
        wal.durable_lsn()
    );
}

/// B2-9: `::ffff:127.0.0.1` must be canonicalized to the v4 loopback and
/// rejected, not pass the v6 loopback check and be projected as a v4 block.
#[tokio::test]
async fn mapped_loopback_is_rejected_after_canonicalization() {
    let mut s = svc(Box::new(DroppingApplier::new()));
    let mapped_loopback: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
    assert!(
        s.enforce(block_cmd(mapped_loopback, 60)).await.is_err(),
        "mapped v4 loopback must be rejected after canonicalization"
    );
    // A mapped public address is blockable (canonical v4 form).
    let mapped_public: IpAddr = "::ffff:8.8.8.8".parse().unwrap();
    assert!(
        s.enforce(block_cmd(mapped_public, 60)).await.is_ok(),
        "mapped public address must be blockable"
    );
}

/// B2-25: a block that cannot fit the RAM budget is rejected BEFORE journaling,
/// so no durable WAL record is left without a store mutation.
#[tokio::test]
async fn block_at_capacity_is_rejected_before_wal() {
    let mut s = svc(Box::new(DroppingApplier::new()));
    // Zero budget → every new block exceeds capacity.
    s.store
        .traffic
        .ram_limit_mb
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let ip: IpAddr = "203.0.113.5".parse().unwrap();
    let r = s.enforce(block_cmd(ip, 60)).await;
    assert!(
        matches!(r, Err(EnforcementError::Storage(_))),
        "capacity failure must surface before the WAL append, got {r:?}"
    );
}

/// RS-AUD-006: a RAM-exhausted store still accepts a refresh for an
/// already-tracked IP (occupied update needs no new capacity).
#[tokio::test]
async fn block_existing_ip_at_capacity_is_accepted() {
    let mut s = svc(Box::new(DroppingApplier::new()));
    s.store
        .traffic
        .ram_limit_mb
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let mut i = 0u32;
    let rec = |ip: IpAddr| {
        Value::IpRecord(IpRecord {
            ip,
            request_count: 0,
            ewma_rps: 0.0,
            cusum_s: 0.0,
            baseline_rps: 0.0,
            prev_sample_hot: false,
            sample_count: 0,
            relative_breach_streak: 0,
            pulse_samples_in_window: 0,
            pulse_window_start_ns: 0,
            first_seen_ns: 0,
            last_seen_ns: 0,
            bytes_in: 0,
            status_dist: [0; 5],
            proto_fingerprint: 0,
            threat_score: 0.0,
            block_state: BlockState::Clean,
            variance: 0.1,
            last_bucket_ns: 0,
            last_flush_ns: 0,
            adaptive_sample_count: 0,
            recovery_count: 0,
            bucket_accum_pps: 0.0,
            detector_mode: 0,
        })
    };
    while s
        .store
        .insert(
            IpAddr::from([10, 1, (i >> 8) as u8, i as u8]),
            rec(IpAddr::from([10, 1, (i >> 8) as u8, i as u8])),
            None,
            1 << 20,
        )
        .is_ok()
    {
        i += 1;
    }
    let ip = IpAddr::from([10, 1, 0, 0]);
    assert!(s.store.get(&ip).is_some(), "target must be tracked");
    assert!(
        s.enforce(block_cmd(ip, 60)).await.is_ok(),
        "refresh of an existing IP at capacity must be accepted"
    );
}

/// RS-AUD-007: a full active-CIDR table rejects a new CIDR block before WAL.
#[tokio::test]
async fn cidr_block_at_ceiling_is_rejected() {
    let mut s = svc(Box::new(DroppingApplier::new()));
    for i in 0..ramshield_storage::Store::MAX_ACTIVE_CIDRS {
        let ip = IpAddr::from([10, (i >> 8) as u8, i as u8, 0]);
        s.store.insert_active_cidr(IpNetwork::new(ip, 24).unwrap());
    }
    let net = IpNetwork::new("192.0.2.0".parse().unwrap(), 24).unwrap();
    let cmd = EnforceCommand {
        cidr: Some(net),
        ..block_cmd(net.addr(), 60)
    };
    assert!(
        s.enforce(cmd).await.is_err(),
        "CIDR block at the active ceiling must fail, not diverge"
    );
}

/// F-05: a CIDR slot reserved before journaling must be released when the WAL
/// append fails, so the ceiling counter can never drift above the durable log
/// (a reservation that outlives its WAL record would silently consume capacity).
///
/// F-05/F2: a CIDR slot reserved before journaling is retained when the WAL
/// append fails AFTER the record became durable (segment-rotation failure:
/// the record is written and synced before `create_segment` errors). Rolling
/// back then would delete store state the durable log describes — the exact
/// F-05 divergence class. `append_wal_reserving` keeps the reservation on a
/// poisoned WAL; replay rebuilds the store on reopen either way.
///
/// Scope note: this does NOT reproduce the original concurrent-admission race —
/// that window is closed at the design level by the exclusive
/// `CheckpointShared::barrier` serializing enforcers, so a single-task test
/// cannot reach it. What is testable: the keep-on-durable-failure arm.
#[tokio::test]
async fn cidr_reservation_kept_when_wal_rotation_fails_after_durable() {
    let dir = std::env::temp_dir().join(format!("rs_enf_f05_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = svc_with_tiny_wal(&dir);
    // Fill to MAX-2 so cmd-1's reservation commits into MAX-1 and cmd-2's
    // reservation consumes the LAST slot.
    for i in 0..ramshield_storage::Store::MAX_ACTIVE_CIDRS - 2 {
        let ip = IpAddr::from([10, (i >> 8) as u8, i as u8, 0]);
        s.store.insert_active_cidr(IpNetwork::new(ip, 24).unwrap());
    }
    assert_eq!(
        s.store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed),
        ramshield_storage::Store::MAX_ACTIVE_CIDRS - 2,
        "test precondition: two CIDR slots free"
    );
    // First append succeeds and rotates past segment 0; poison the NEXT
    // rotation target so the CIDR block's append fails durably-first.
    let net1 = IpNetwork::new("192.0.2.0".parse().unwrap(), 24).unwrap();
    let cmd1 = EnforceCommand {
        cidr: Some(net1),
        ..block_cmd(net1.addr(), 60)
    };
    s.enforce(cmd1).await.unwrap();
    // A successful CIDR block must keep its slot: the guard commit must have
    // landed (a missing commit rolls back at exit and leaves MAX-2).
    assert_eq!(
        s.store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed),
        ramshield_storage::Store::MAX_ACTIVE_CIDRS - 1,
        "a successful CIDR block commits its reserved slot"
    );
    assert!(
        s.store.active_cidrs.contains_key(&net1),
        "a committed CIDR stays active"
    );
    let next_seg = next_segment_path(&dir);
    std::fs::create_dir_all(&next_seg).unwrap();
    let net = IpNetwork::new("198.51.100.0".parse().unwrap(), 24).unwrap();
    let cmd = EnforceCommand {
        cidr: Some(net),
        ..block_cmd(net.addr(), 60)
    };
    assert!(
        s.enforce(cmd).await.is_err(),
        "the WAL append failure must fail the command"
    );
    // F2: the record was written and synced before `create_segment` errored, so
    // it is durable. The reservation must be KEPT — rolling it back would delete
    // store state the durable log describes (the F-05 divergence we are fixing).
    assert_eq!(
        s.store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed),
        ramshield_storage::Store::MAX_ACTIVE_CIDRS,
        "a durable WAL record must keep its reserved CIDR slot"
    );
    assert!(
        s.store.active_cidrs.contains_key(&net),
        "the durably-journalled CIDR stays in the active set"
    );
    std::fs::remove_dir_all(&next_seg).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// F-01: refreshing an already-active CIDR at a full table must be accepted —
/// it occupies an existing slot, so no new admission is needed (mirrors the IP
/// path's RS-AUD-006 refresh-at-capacity behaviour).
#[tokio::test]
async fn cidr_refresh_at_ceiling_is_accepted() {
    let mut s = svc(Box::new(DroppingApplier::new()));
    let mut first: Option<IpNetwork> = None;
    for i in 0..ramshield_storage::Store::MAX_ACTIVE_CIDRS {
        let ip = IpAddr::from([10, (i >> 8) as u8, i as u8, 0]);
        let net = IpNetwork::new(ip, 24).unwrap();
        if first.is_none() {
            first = Some(net);
        }
        s.store.insert_active_cidr(net);
    }
    // Guard against a vacuous test: the fill must actually reach the ceiling.
    assert_eq!(
        s.store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed),
        ramshield_storage::Store::MAX_ACTIVE_CIDRS,
        "test precondition: CIDR table must be full"
    );
    // The table is full; refreshing an already-admitted CIDR must succeed.
    let net = first.expect("at least one inserted");
    let cmd = EnforceCommand {
        cidr: Some(net),
        ..block_cmd(net.addr(), 60)
    };
    assert!(
        s.enforce(cmd).await.is_ok(),
        "refresh of an existing CIDR at capacity must be accepted"
    );
}

/// F-INV-013: CRDT merge failure after WAL sync must report committed=true.
/// The WAL record is durable (append_mesh_wal already synced), so the result
/// must say committed=true, applied=false, with an error — not committed=false.
/// RS-AUDIT-002 / F-06: the unblock-only path (tombstone for one origin while
/// another origin dot still blocks the IP) routes WAL append/sync failures
/// through wal_failure(): a failed command mutates no CRDT or Store state,
/// the surviving origin remains effective, the writer reopens in-process, and
/// later successful unblocks update the effective state correctly.
#[cfg(feature = "mesh")]
#[tokio::test]
async fn unblock_only_wal_failure_reopens_without_daemon_restart() {
    use ramshield_mesh::aworset::{
        AworsetBlocklist, ClusterBlockDelta, ClusterDot, ClusterUnblockDelta,
    };
    let dir =
        std::env::temp_dir().join(format!("rs_enf_unblock_only_poison_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mesh = Arc::new(AworsetBlocklist::new(7));
    let mut s = svc_with_tiny_wal(&dir).with_mesh_blocklist(Arc::clone(&mesh));
    let target: IpAddr = "10.62.0.2".parse().unwrap();
    // Local block creates origin dot 1 (node 7) and active Store/blocked state.
    s.enforce(block_cmd(target, 60)).await.unwrap();
    assert!(s.blocked_ips.contains(&target));
    assert!(s.store.get_all_blocked_ips().contains(&target));
    // Second independent origin dot for the same IP, then remove only that one.
    let foreign_dot = ClusterDot {
        node_id: 8,
        incarnation: Uuid::new_v4(),
        counter: 1,
    };
    assert!(
        mesh.merge_delta(&ClusterBlockDelta {
            ip: target,
            dot: foreign_dot,
            created_at_ms: 1,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        })
        .is_applied()
    );
    let delta = ClusterUnblockDelta {
        ip: target,
        dot: foreign_dot,
        removed_by: 9,
        attestation: None,
    };
    assert!(
        mesh.would_be_blocked_after_unblock(&delta, 0),
        "the surviving origin must still block the IP"
    );

    // Poison the next rotation target: the unblock-only append will fail.
    let next_seg = next_segment_path(&dir);
    std::fs::create_dir_all(&next_seg).unwrap();
    let result = s.persist_and_merge_unblock_only(&delta).await;
    assert!(result.is_err(), "poisoned WAL append must fail");
    assert!(
        mesh.needs_merge_unblock(&delta),
        "failed command must not merge a tombstone"
    );
    assert!(
        mesh.export_snapshot().unblocks.is_empty(),
        "failed command must leave tombstone list empty"
    );
    assert!(
        mesh.is_blocked(&target, 0),
        "surviving origin must remain effective in the CRDT"
    );
    assert!(
        s.blocked_ips.contains(&target) && s.store.get_all_blocked_ips().contains(&target),
        "failed command must not release Store projection"
    );
    assert!(s.wal.as_ref().unwrap().is_poisoned());

    // Clear the obstruction; the failure handler must reopen in-process. The
    // next retry either completes the reopen-failed command attempt or succeeds.
    std::fs::remove_dir_all(&next_seg).unwrap();
    let mut merged = false;
    for _ in 0..4 {
        if s.persist_and_merge_unblock_only(&delta).await.is_ok() {
            merged = true;
            break;
        }
    }
    assert!(merged, "writer must recover without restart after poison");
    assert!(!s.wal.as_ref().unwrap().is_poisoned());
    assert!(s.store.get_all_blocked_ips().contains(&target));
    let snap = mesh.export_snapshot();
    assert_eq!(snap.unblocks.len(), 1, "one origin tombstone merged");
    assert!(
        snap.blocks.iter().any(|b| b.ip == target),
        "surviving origin entry still blocks the IP"
    );
    assert!(
        mesh.is_blocked(&target, 0),
        "effective state remains blocked while one origin survives"
    );

    // Later successful unblocks: remove the surviving origin through the
    // normal unblock path; the effective CRDT and Store state must clear.
    s.enforce(unblock_cmd(target)).await.unwrap();
    assert!(
        !mesh.is_blocked(&target, 0),
        "after all origins are removed the CRDT is no longer blocked"
    );
    assert!(
        !s.blocked_ips.contains(&target),
        "after all origins are removed the projection is released"
    );
    assert!(
        !s.store.get_all_blocked_ips().contains(&target),
        "after all origins are removed the Store is no longer blocked"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F-INT-08: an ENOSPC write failure during a mesh mutation must not produce
/// a false durable ACK: the command fails, no CRDT/Store mutation happens, no
/// WAL record is durable, and the poisoned writer is reopened in-process so
/// the next mesh mutation succeeds without restart.
#[cfg(feature = "mesh")]
#[tokio::test]
async fn disk_full_during_mesh_mutation_no_false_durable_ack() {
    use ramshield_mesh::aworset::AworsetBlocklist;
    let dir = std::env::temp_dir().join(format!("rs_enf_diskfull_mesh_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wal = Arc::new(
        Wal::open(
            dir.to_str().unwrap(),
            false,
            ramshield_types::Durability::None,
            64,
            0,
        )
        .unwrap(),
    );
    let mesh = Arc::new(AworsetBlocklist::new(7));
    let mut s = svc(Box::new(RecordingApplier::new()))
        .with_wal(Arc::clone(&wal))
        .with_mesh_blocklist(Arc::clone(&mesh));
    let target: IpAddr = "10.63.0.1".parse().unwrap();
    // First successful mutation creates a segment for the log.
    let warm: IpAddr = "10.63.0.2".parse().unwrap();
    s.enforce(block_cmd(warm, 60)).await.unwrap();
    let journal_len_before = wal.replay().unwrap().len();

    wal.fail_next_diskfull_for_testing();
    let result = s.enforce(block_cmd(target, 60)).await;
    assert!(result.is_err(), "disk-full append must fail the command");
    assert!(
        !s.blocked_ips.contains(&target),
        "no Store mutation on a failed durable append"
    );
    assert!(
        mesh.export_snapshot().blocks.is_empty()
            || !mesh.export_snapshot().blocks.iter().any(|b| b.ip == target),
        "no CRDT mutation on a failed durable append"
    );
    assert_eq!(
        wal.replay().unwrap().len(),
        journal_len_before,
        "no durable record may be written for the failed mutation"
    );

    // The handler must have reopened the poisoned writer in-process.
    let mut recovered = false;
    for octet in 3..=5u8 {
        let next: IpAddr = std::net::Ipv4Addr::new(10, 63, 0, octet).into();
        if s.enforce(block_cmd(next, 60)).await.is_ok() {
            recovered = true;
            assert!(s.blocked_ips.contains(&next));
            break;
        }
    }
    assert!(
        recovered,
        "writer must recover without restart after ENOSPC"
    );
    assert!(!wal.is_poisoned());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "mesh")]
#[tokio::test]
async fn crdt_merge_failure_reports_committed_true() {
    use ramshield_mesh::aworset::AworsetBlocklist;
    let dir = std::env::temp_dir().join(format!(
        "rs_enf_crdt_fail_{}_{}",
        std::process::id(),
        "merge"
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let wal = Arc::new(
        Wal::open(
            dir.to_str().expect("dir"),
            false,
            ramshield_types::Durability::GroupCommit,
            64 * 1024 * 1024,
            0,
        )
        .expect("wal"),
    );
    // node_id=0 → prepare_ban emits dot with node_id=0 → merge_delta rejects.
    let mesh = Arc::new(AworsetBlocklist::new(0));
    let mut s = svc(Box::new(RecordingApplier::new()))
        .with_wal(Arc::clone(&wal))
        .with_mesh_blocklist(Arc::clone(&mesh));
    let target: IpAddr = "203.0.113.50".parse().expect("ip");
    let result = s
        .enforce(block_cmd(target, 60))
        .await
        .expect("enforce call");
    assert!(
        result.committed,
        "CRDT merge failure after WAL sync must report committed=true"
    );
    assert!(
        !result.applied,
        "CRDT merge failure must report applied=false"
    );
    assert!(
        result.error.as_deref() == Some("CRDT merge failed"),
        "error must name the failure"
    );
    assert!(
        result.wal_lsn.unwrap_or(0) >= 1,
        "WAL record must be durable (lsn={})",
        result.wal_lsn.unwrap_or(0)
    );
}

/// Deterministic stale-block-vs-tombstone test: a tombstone for the same key
/// with a higher counter dominates the next local block, so the merge returns
/// `NoChange`. That is durable-but-unapplied: no Store/XDP projection and no
/// accepted ACK.
#[cfg(feature = "mesh")]
#[tokio::test]
async fn stale_block_dominated_by_tombstone_is_not_projected() {
    use ramshield_mesh::aworset::{AworsetBlocklist, ClusterDot, ClusterUnblockDelta};
    let dir = std::env::temp_dir().join(format!(
        "rs_enf_crdt_stale_{}_{}",
        std::process::id(),
        "tombstone"
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let wal = Arc::new(
        Wal::open(
            dir.to_str().expect("dir"),
            false,
            ramshield_types::Durability::GroupCommit,
            64 * 1024 * 1024,
            0,
        )
        .expect("wal"),
    );
    let mesh = Arc::new(AworsetBlocklist::new(7));
    let target: IpAddr = "203.0.113.78".parse().expect("ip");
    // Reserve the local node's incarnation and consume dot counter 1.
    let probe = mesh.prepare_ban(target, 60_000, 1).expect("prepare probe");
    // A tombstone for the same key with a higher counter dominates the next
    // local block delta.
    let tombstone = ClusterUnblockDelta {
        ip: target,
        dot: ClusterDot {
            node_id: probe.dot.node_id,
            incarnation: probe.dot.incarnation,
            counter: probe.dot.counter + 1,
        },
        removed_by: 7,
        attestation: None,
    };
    assert!(
        mesh.merge_unblock_delta(&tombstone),
        "tombstone must be accepted"
    );
    let mut s = svc(Box::new(RecordingApplier::new()))
        .with_wal(Arc::clone(&wal))
        .with_mesh_blocklist(Arc::clone(&mesh));
    let result = s
        .enforce(block_cmd(target, 60))
        .await
        .expect("enforce call");
    assert!(
        result.committed,
        "WAL append must still report committed=true"
    );
    assert!(
        !result.applied,
        "tombstone-dominated block must not report applied"
    );
    assert_eq!(result.error.as_deref(), Some("CRDT merge no change"));
    assert!(
        !s.blocked_ips.contains(&target),
        "stale block must not reach Store/XDP projection"
    );
    assert!(
        !mesh.is_blocked(&target, 0),
        "authoritative CRDT must remain unblocked"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F-013 (review): queue lifecycle tests for the pending block-projection
/// retry path: commit on retry, deadline preservation, expired skip, and
/// the CIDR-vs-IP unblock domain split.
mod pending_projection_tests {
    use super::*;

    fn ip() -> IpAddr {
        "203.0.113.77".parse().unwrap()
    }

    fn pending(ttl_seconds: u64, deadline: Option<Instant>) -> PendingBlockProjection {
        let mut cmd = block_cmd(ip(), ttl_seconds);
        cmd.ttl_seconds = ttl_seconds;
        PendingBlockProjection { cmd, deadline }
    }

    /// Retry commits a queued block into the Store, clears the queue and
    /// marks the XDP projection stale so reconcile re-arms the kernel.
    #[test]
    fn pending_repair_commits_and_marks_projection_stale() {
        let mut s = svc(Box::new(RecordingApplier::new()));
        // mark_xdp_projection_stale only latches when the projection is active.
        s.metrics
            .xdp_projection_active
            .store(true, Ordering::Release);
        s.metrics.xdp_projection_stale.store(0, Ordering::Relaxed);
        s.pending_block_projection
            .push(pending(60, Some(Instant::now() + Duration::from_secs(60))));
        s.retry_pending_block_projection();
        assert!(
            s.pending_block_projection.is_empty(),
            "queue drained on success"
        );
        assert!(
            s.blocked_ips.contains(&ip()),
            "block projected into the service set"
        );
        assert!(
            s.metrics.xdp_projection_stale.load(Ordering::Relaxed) != 0,
            "XDP reconcile must be signalled to re-arm the kernel"
        );
    }

    /// The repair uses the REMAINING time to the original deadline, never a
    /// fresh full TTL.
    /// Mutation: apply the old `cmd.ttl_seconds` unchanged and bucket lands
    /// ~60s out instead of ~2s.
    #[test]
    fn pending_repair_preserves_original_deadline() {
        let mut s = svc(Box::new(RecordingApplier::new()));
        let deadline = Instant::now() + Duration::from_secs(2);
        s.pending_block_projection.push(pending(60, Some(deadline)));
        s.retry_pending_block_projection();
        let (bucket, _) = s.expirations.get(&ip()).expect("expiry scheduled");
        let now_elapsed = s.epoch.elapsed().as_secs();
        assert!(
            *bucket <= now_elapsed + 4,
            "repaired block must expire near the ORIGINAL deadline, bucket={bucket} now={now_elapsed}"
        );
    }

    /// An already-expired pending block is dropped, never resurrected.
    #[test]
    fn expired_pending_block_is_not_resurrected() {
        let mut s = svc(Box::new(RecordingApplier::new()));
        s.pending_block_projection
            .push(pending(60, Some(Instant::now() - Duration::from_secs(1))));
        s.retry_pending_block_projection();
        assert!(s.pending_block_projection.is_empty());
        assert!(
            !s.blocked_ips.contains(&ip()),
            "expired block must not be re-applied"
        );
    }

    /// CIDR unblock must NOT cancel an explicit-IP pending repair sharing
    /// cmd.ip; an explicit-IP unblock of the same address MUST.
    #[tokio::test]
    async fn cidr_unblock_does_not_cancel_explicit_ip_pending_repair() {
        let mut s = svc(Box::new(RecordingApplier::new()));
        s.pending_block_projection
            .push(pending(60, Some(Instant::now() + Duration::from_secs(60))));
        let mut cidr_unblock = unblock_cmd(ip());
        cidr_unblock.cidr = Some("203.0.113.0/24".parse().unwrap());
        s.enforce(cidr_unblock).await.expect("cidr unblock");
        assert!(
            !s.pending_block_projection.is_empty(),
            "a CIDR unblock is a different domain and must not drain the IP repair queue"
        );
        s.enforce(unblock_cmd(ip()))
            .await
            .expect("explicit unblock");
        assert!(
            s.pending_block_projection.is_empty(),
            "explicit-IP unblock must cancel the pending repair"
        );
    }

    /// WAL poison flow: a write failure poisons the handle. Production must
    /// reopen it (no daemon restart) and refuse the failing command without
    /// mutating state. The reopen ALERT path is in EnforcementService::wal_failure;
    /// this test drives it through real `enforce()` calls.
    #[tokio::test]
    async fn poisoned_wal_is_reopened_without_daemon_restart() {
        let dir = std::env::temp_dir().join(format!("rs_enf_poison_reopen_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = svc_with_tiny_wal(&dir);
        let blocked: IpAddr = "10.61.0.1".parse().unwrap();
        s.enforce(block_cmd(blocked, 1)).await.unwrap();

        // Poison the NEXT rotation target so the following append fails.
        let next_seg = next_segment_path(&dir);
        std::fs::create_dir_all(&next_seg).unwrap();
        let rejected: IpAddr = "10.61.0.2".parse().unwrap();
        assert!(s.enforce(block_cmd(rejected, 1)).await.is_err());
        assert!(
            !s.blocked_ips.contains(&rejected),
            "a failed WAL append must not mutate blocked state"
        );

        // Clear the cause. No manual wal.reopen() here: the failure handler must
        // have attempted it. At most one further command can fail if the first
        // reopen happened while the obstruction still existed.
        std::fs::remove_dir_all(&next_seg).unwrap();
        let mut recovered = false;
        for octet in 3..=5u8 {
            let target: IpAddr = std::net::Ipv4Addr::new(10, 61, 0, octet).into();
            if s.enforce(block_cmd(target, 1)).await.is_ok() {
                recovered = true;
                assert!(s.blocked_ips.contains(&target));
                break;
            }
        }
        assert!(
            recovered,
            "poisoned WAL must recover in-process, not only on restart"
        );
        assert!(!s.wal.as_ref().unwrap().is_poisoned());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-002: a CRDT admission refusal at recovery capacity must NOT leave a
    /// durable mesh mutation behind — otherwise boot replay resurrects a block
    /// the live path rejected. The mutation must be refused BEFORE the WAL
    /// append, with no state or cursor change.
    #[cfg(feature = "mesh")]
    #[tokio::test]
    async fn mesh_capacity_rejection_is_not_journaled() {
        use ramshield_mesh::aworset::{ClusterBlockDelta, ClusterDot};

        let dir = std::env::temp_dir().join(format!("rs_enf_cap_reject_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wal = Arc::new(
            Wal::open(
                dir.to_str().unwrap(),
                false,
                ramshield_types::Durability::Fsync,
                1 << 20,
                1 << 24,
            )
            .unwrap(),
        );
        // MAX_RECOVERY_ENTRIES is fixed at 65_536 (mesh transport). Fill the CRDT
        // to the cap with distinct dots, one per IP, without touching the WAL.
        let mesh = Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(7));
        for n in 0..65_536u32 {
            let ip: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(
                10,
                (n >> 16) as u8,
                (n >> 8) as u8,
                n as u8,
            ));
            assert!(
                mesh.merge_delta(&ClusterBlockDelta {
                    ip,
                    dot: ClusterDot {
                        node_id: 11,
                        incarnation: uuid::Uuid::from_u128(0xC0FFEE),
                        counter: 1,
                    },
                    created_at_ms: 0,
                    expires_at_ms: u64::MAX,
                    tier: 2,
                    attestation: None,
                })
                .is_applied()
            );
        }
        let mut s = svc(Box::new(RecordingApplier::new()))
            .with_wal(Arc::clone(&wal))
            .with_mesh_blocklist(Arc::clone(&mesh));

        let target: IpAddr = "10.200.0.1".parse().unwrap();
        let result = s.enforce(block_cmd(target, 60)).await;
        assert!(
            result.is_err(),
            "admission refusal must be an error before durability, got {result:?}"
        );
        assert!(
            !mesh.is_blocked(&target, 0),
            "rejected block must not enter CRDT"
        );
        assert_eq!(
            wal.durable_lsn(),
            0,
            "rejected mutation must not be journaled"
        );
        let replayed = wal.replay().unwrap();
        assert!(
            replayed
                .iter()
                .all(|e| !matches!(e, WalEntry::MeshMutation { .. })),
            "no mesh mutation may survive to recovery for a live-rejected operation"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
