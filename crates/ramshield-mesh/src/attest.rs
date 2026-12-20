//! F-023: per-operation origin attestations.
//!
//! A transport envelope authenticates the RELAY (the configured peer that
//! sent the frame). Recovery/Sync snapshots and WAL batches legitimately
//! carry operations authored by OTHER nodes, so the sender's signature proves
//! nothing about who authored each operation. Every CRDT operation therefore
//! carries a detached Ed25519 attestation signed by its AUTHOR, verified on
//! ingest against the author's configured key.
//!
//! Scope: `Block` operations and `Unblock` (removal) operations. The
//! attestation is over a domain-separated canonical tuple (stable field order,
//! same serializer both sides), so a relay cannot mutate any signed field.
//!
//! Legacy compatibility: the fields are `#[serde(default)]`. An unattested
//! operation from a FOREIGN origin is rejected on the wire (fail closed); an
//! unattested operation from the envelope sender itself is authenticated by
//! the frame signature and remains accepted (pre-attestation peers, direct
//! traffic).

use crate::aworset::{ClusterBlockDelta, ClusterUnblockDelta};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

/// Domain separation for operation attestations.
pub const OP_ATTEST_DOMAIN: &str = "ramshield-mesh-op-attest-v1";

/// Canonical bytes a `Block` attestation signs.
///
/// F-09/RS-AUDIT-001: hand-written infallible JSON-array encoding (same bytes
/// as the previous serde_json tuple serialization; asserted by golden test
/// `payload_bytes_match_serde_json_golden`). No Result, no panic, no shared
/// empty fallback on a serialization error path.
pub fn block_payload(delta: &ClusterBlockDelta) -> Vec<u8> {
    format!(
        "[\"{}\",\"block\",\"{}\",{},\"{}\",{},{},{},{}]",
        OP_ATTEST_DOMAIN,
        delta.ip,
        delta.dot.node_id,
        delta.dot.incarnation,
        delta.dot.counter,
        delta.created_at_ms,
        delta.expires_at_ms,
        delta.tier,
    )
    .into_bytes()
}

/// Canonical bytes an `Unblock` attestation signs.
///
/// The signer is the node PERFORMING the removal (`removed_by`), not the
/// author of the removed dot: `dot` is the observed-remove high-water mark.
pub fn unblock_payload(removed_by: u32, delta: &ClusterUnblockDelta) -> Vec<u8> {
    format!(
        "[\"{}\",\"unblock\",{},\"{}\",{},\"{}\",{}]",
        OP_ATTEST_DOMAIN,
        removed_by,
        delta.ip,
        delta.dot.node_id,
        delta.dot.incarnation,
        delta.dot.counter,
    )
    .into_bytes()
}

pub fn sign_block(signing: &SigningKey, delta: &ClusterBlockDelta) -> String {
    hex::encode(signing.sign(&block_payload(delta)).to_bytes())
}

pub fn sign_unblock(signing: &SigningKey, removed_by: u32, delta: &ClusterUnblockDelta) -> String {
    hex::encode(signing.sign(&unblock_payload(removed_by, delta)).to_bytes())
}

pub fn verify_block(vk: &VerifyingKey, delta: &ClusterBlockDelta, attestation: &str) -> bool {
    verify(vk, &block_payload(delta), attestation)
}

pub fn verify_unblock(
    vk: &VerifyingKey,
    removed_by: u32,
    delta: &ClusterUnblockDelta,
    attestation: &str,
) -> bool {
    verify(vk, &unblock_payload(removed_by, delta), attestation)
}

fn verify(vk: &VerifyingKey, payload: &[u8], attestation: &str) -> bool {
    let Ok(bytes) = hex::decode(attestation) else {
        return false;
    };
    let Ok(sig) = Signature::from_slice(&bytes) else {
        return false;
    };
    vk.verify(payload, &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aworset::ClusterDot;
    use std::net::{IpAddr, Ipv4Addr};

    fn keys(seed: u8) -> (SigningKey, VerifyingKey) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let vk = sk.verifying_key();
        (sk, vk)
    }

    fn block() -> ClusterBlockDelta {
        ClusterBlockDelta {
            ip: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 11)),
            dot: ClusterDot {
                node_id: 7,
                incarnation: uuid::Uuid::from_u128(0xAA),
                counter: 3,
            },
            created_at_ms: 1_700_000_000_000,
            expires_at_ms: 1_700_000_060_000,
            tier: 2,
            attestation: None,
        }
    }

    #[test]
    fn payload_bytes_match_serde_json_golden() {
        let b = block();
        let expected_block = serde_json::to_vec(&(
            OP_ATTEST_DOMAIN,
            "block",
            b.ip,
            b.dot.node_id,
            b.dot.incarnation,
            b.dot.counter,
            b.created_at_ms,
            b.expires_at_ms,
            b.tier,
        ))
        .expect("serde_json tuple");
        assert_eq!(block_payload(&b), expected_block);
        let u = ClusterUnblockDelta {
            ip: b.ip,
            dot: b.dot,
            removed_by: 9,
            attestation: None,
        };
        let expected_unblock = serde_json::to_vec(&(
            OP_ATTEST_DOMAIN,
            "unblock",
            9u32,
            u.ip,
            u.dot.node_id,
            u.dot.incarnation,
            u.dot.counter,
        ))
        .expect("serde_json tuple");
        assert_eq!(unblock_payload(9, &u), expected_unblock);
        // IPv6 fixture: Display/serde compatibility for canonical bytes.
        let mut v6 = block();
        v6.ip = IpAddr::V6("2001:db8::11".parse().expect("v6"));
        let expected_v6 = serde_json::to_vec(&(
            OP_ATTEST_DOMAIN,
            "block",
            v6.ip,
            v6.dot.node_id,
            v6.dot.incarnation,
            v6.dot.counter,
            v6.created_at_ms,
            v6.expires_at_ms,
            v6.tier,
        ))
        .expect("serde_json v6 tuple");
        assert_eq!(block_payload(&v6), expected_v6);
        let u6 = ClusterUnblockDelta {
            ip: v6.ip,
            dot: v6.dot,
            removed_by: 9,
            attestation: None,
        };
        let expected_u6 = serde_json::to_vec(&(
            OP_ATTEST_DOMAIN,
            "unblock",
            9u32,
            u6.ip,
            u6.dot.node_id,
            u6.dot.incarnation,
            u6.dot.counter,
        ))
        .expect("serde_json v6 unblock tuple");
        assert_eq!(unblock_payload(9, &u6), expected_u6);
    }

    #[test]
    fn block_attestation_round_trips_and_rejects_tampering() {
        let (sk, vk) = keys(7);
        let delta = block();
        let sig = sign_block(&sk, &delta);
        assert!(verify_block(&vk, &delta, &sig));
        // Wrong key rejects.
        let (_, other) = keys(8);
        assert!(!verify_block(&other, &delta, &sig));
        // Every signed field is bound: counter, ip, expiry, tier.
        let mut tampered = delta.clone();
        tampered.dot.counter = 4;
        assert!(!verify_block(&vk, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 12));
        assert!(!verify_block(&vk, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.expires_at_ms += 1;
        assert!(!verify_block(&vk, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.tier = 0;
        assert!(!verify_block(&vk, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.created_at_ms += 1;
        assert!(!verify_block(&vk, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.dot.node_id = 8;
        assert!(!verify_block(&vk, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.dot.incarnation = uuid::Uuid::from_u128(0xAB);
        assert!(!verify_block(&vk, &tampered, &sig));
        // Garbage attestation never panics.
        assert!(!verify_block(&vk, &delta, "zz"));
        assert!(!verify_block(&vk, &delta, ""));
    }

    #[test]
    fn unblock_attestation_binds_remover_and_dot() {
        let (sk, vk) = keys(7);
        let delta = ClusterUnblockDelta {
            ip: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 11)),
            dot: ClusterDot {
                node_id: 9,
                incarnation: uuid::Uuid::from_u128(0xBB),
                counter: 5,
            },
            removed_by: 7,
            attestation: None,
        };
        let sig = sign_unblock(&sk, 7, &delta);
        assert!(verify_unblock(&vk, 7, &delta, &sig));
        // A different claimed remover does not verify.
        assert!(!verify_unblock(&vk, 8, &delta, &sig));
        // The removed dot is bound.
        let mut tampered = delta.clone();
        tampered.dot.counter = 6;
        assert!(!verify_unblock(&vk, 7, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.dot.node_id = 10;
        assert!(!verify_unblock(&vk, 7, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.dot.incarnation = uuid::Uuid::from_u128(0xBC);
        assert!(!verify_unblock(&vk, 7, &tampered, &sig));
        let mut tampered = delta.clone();
        tampered.ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 99));
        assert!(!verify_unblock(&vk, 7, &tampered, &sig));
    }
}
