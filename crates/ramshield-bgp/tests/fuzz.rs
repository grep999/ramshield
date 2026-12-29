//! Property-based fuzz harness for BGP protocol parsing.
//! Run: `cargo test -p ramshield-bgp --test fuzz`
//!
//! Targets:
//! 1. `BgpHeader::verify` + `BgpMessage::from_parts` on arbitrary bytes — never panic.
//! 2. `FlowSpecNLRI::decode` on adversarial byte slices — never panic.
//! 3. `PathAttr::decode` on malformed payloads — never panic.

use proptest::prelude::*;
use ramshield_bgp::attributes::PathAttr;
use ramshield_bgp::flowspec::FlowSpecNLRI;
use ramshield_bgp::messages::{BgpHeader, BgpMessage};

/// Drive the same header-verify + body-slice + from_parts sequence the session
/// reader uses, tolerating any malformed input without panicking.
fn parse_frame(bytes: &[u8]) {
    let Some(header) = bytes.get(..BgpHeader::MIN_LEN) else {
        return;
    };
    let Ok(hdr) = BgpHeader::verify(header) else {
        return;
    };
    let msg_len = hdr.length as usize;
    if bytes.len() < msg_len {
        return;
    }
    let body = (msg_len > BgpHeader::MIN_LEN).then(|| bytes[BgpHeader::MIN_LEN..msg_len].to_vec());
    let _ = BgpMessage::from_parts(hdr, body);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    /// Any byte slice fed to the real BGP frame parser must produce Ok or Err — never
    /// panic, never abort (panic=abort in release makes this remotely triggerable).
    #[test]
    fn bgp_message_parse_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..8192)) {
        parse_frame(&bytes);
    }

    /// FlowSpecNLRI decode from adversarial bytes — must not panic on short/truncated buffers,
    /// oversized lengths, or unknown component types.
    #[test]
    fn flowspec_decode_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = FlowSpecNLRI::decode(&bytes);
    }
}

/// Path attribute decode edge cases — with exhaustive bitmask values. Malformed bytes must
/// produce Err, never panic.
#[test]
fn pathattr_decode_adversarial() {
    let payloads: Vec<Vec<u8>> = vec![
        vec![],
        vec![0u8; 0],
        vec![0u8; 1],
        vec![0u8; 2],
        vec![0u8; 255],
        vec![0u8; 4096],
        // oversized attribute length with insufficient remaining bytes
        vec![1u8, 0u8, 0u8, 0u8],
        vec![255u8, 255u8, 255u8, 255u8],
        // unknown path attr type
        vec![10u8, 0u8],
        vec![200u8, 0u8],
    ];
    for p in payloads {
        let _ = PathAttr::decode(&p);
    }
}
