//! Phase 4 integration test: CGNAT graduated mitigation end-to-end.
//!
//! Simulates a high-entropy shared-infra (CGNAT) decision: the daemon
//! classifies the fingerprint as shared, clamps the tier from hard-drop
//! to Challenge (PoW), publishes the rule into SHM, and announces the ban
//! to the cluster mesh. Verifies both side-effects (SHM slot + mesh delta)
//! agree on Tier 2. No tempfile dep needed — SHM manager falls back to a
//! per-process temp path on non-Linux, and open_or_create() handles both.

use ramshield_cgnat::{
    CGNAT_TIER_CHALLENGE, CGNAT_TIER_XDP_DROP, CgnatGuard, shm::ShmTableManager,
};
use ramshield_mesh::aworset::AworsetBlocklist;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

#[test]
fn test_end_to_end_cgnat_shielding() {
    // A per-test path under the temp dir, NOT `default_path()`.
    //
    // `default_path()` is the production `/dev/shm/ramshield_rules`: writing
    // the test's rules into it means the test and a running daemon share one
    // table, and a file left behind by an earlier root-owned run would make
    // the ownership check in `open_or_create` reject it. A unique path per
    // test process keeps the test hermetic.
    let shm_path = std::env::temp_dir().join(format!(
        "ramshield-cgnat-it-{}-end_to_end",
        std::process::id()
    ));
    let shm = Arc::new(ShmTableManager::open_or_create(&shm_path).unwrap());
    let mesh = Arc::new(AworsetBlocklist::new(1));

    // Real RFC 6598 address: the old fixture used 203.0.113.195 (TEST-NET-3,
    // NOT shared infra) and hardcoded the clamp in the test, proving only
    // that publish_rule stores its argument.
    let target_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 7, 195));
    let client_hash = 0x1234_5678_9ABC_DEF0;

    // Route the tier through the real clamp path: the classifier's
    // shared-infrastructure arm caps the response at CHALLENGE even at
    // hard-drop-level rate and host density.
    let guard = CgnatGuard::new();
    let tier = guard.classify_subnet(target_ip, 1_000, 200_001);
    assert_eq!(
        tier, CGNAT_TIER_CHALLENGE,
        "shared infra must cap at CHALLENGE, never XDP_DROP({CGNAT_TIER_XDP_DROP}) or BLOCK"
    );

    shm.publish_rule(client_hash, 60_000, tier, 0, true);
    let delta = mesh
        .record_ban(target_ip, 60_000, tier)
        .expect("dot counter available");

    let slot =
        shm.get_slot((client_hash as usize) & (ramshield_cgnat::shm::SHM_TABLE_CAPACITY - 1));
    assert_eq!(
        slot.tier.load(std::sync::atomic::Ordering::Relaxed),
        CGNAT_TIER_CHALLENGE,
        "CGNAT must be Tier 2 (challenge)"
    );
    assert_eq!(delta.tier, CGNAT_TIER_CHALLENGE);
    assert!(mesh.is_blocked(&target_ip, 1_000));
    assert!(
        !mesh.is_blocked(&target_ip, 2_000_000_000_000),
        "ban must expire"
    );
}
