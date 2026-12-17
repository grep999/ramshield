use crate::Result;
use crate::attributes::communities::{BLACKHOLE, NO_EXPORT};
use crate::attributes::encode_community;
use crate::attributes::{
    PathAttr, PathAttrFlags, PathAttrType, as_path_attr, encode_attrs, encode_next_hop, origin_attr,
};
use std::net::{IpAddr, Ipv4Addr};

/// RFC 7999 Blackhole Community
///
/// Community value: 65535:666 (0xFFFF:0x029A)
/// Must always be accompanied by NO_EXPORT (65535:65281) to prevent
/// leaking beyond the immediate transit AS.
///
/// Usage:
///   - announce /32 prefix with community BLACKHOLE + NO_EXPORT
///   - upstream routers set next-hop to null interface (192.0.2.1)
///
/// Example announce structure:
///   ORIGIN IGP
///   COMMUNITY BLACKHOLE NO_EXPORT
///   MP_REACH_NLRI: single /32 prefix
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtbhCommunity {
    /// BLACKHOLE community 65535:666
    pub blackhole: (u16, u16),
    /// NO_EXPORT community 65535:65281
    pub no_export: (u16, u16),
}

impl Default for RtbhCommunity {
    fn default() -> Self {
        Self {
            blackhole: BLACKHOLE,
            no_export: NO_EXPORT,
        }
    }
}

impl RtbhCommunity {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Announce RTBH prefix with communities
///
/// Creates an UPDATE message component:
///   - ORIGIN IGP
///   - AS_PATH (local ASN for eBGP, empty for iBGP)
///   - COMMUNITIES BLACKHOLE + NO_EXPORT
///   - MP_REACH_NLRI: single /32 prefix (SAFI 1, RFC 7999)
pub fn announce_rtbh(
    ip: &str,
    local_asn: u16,
    peer_asn: u16,
    next_hop: Ipv4Addr,
) -> Result<Vec<u8>> {
    let ipaddr: std::net::IpAddr = ip.parse()?;
    let v4 = match ipaddr {
        std::net::IpAddr::V4(v4) => v4,
        std::net::IpAddr::V6(_) => return Err(crate::BgpError::InvalidPrefixLen(129)),
    };
    let bh = encode_community(BLACKHOLE.0, BLACKHOLE.1);
    let ne = encode_community(NO_EXPORT.0, NO_EXPORT.1);

    let origin = origin_attr();
    let as_path = as_path_attr(local_asn, peer_asn);
    let next_hop = PathAttr {
        flags: PathAttrFlags {
            optional: false,
            transitive: true,
            partial: false,
            extended_len: false,
        },
        attr_type: PathAttrType::NextHop,
        value: encode_next_hop(IpAddr::V4(next_hop)),
    };
    let communities_attr = PathAttr {
        flags: PathAttrFlags {
            optional: true,
            transitive: true,
            partial: false,
            extended_len: false,
        },
        attr_type: PathAttrType::Community,
        value: [bh.as_slice(), ne.as_slice()].concat(),
    };
    // B2-14: RTBH is IPv4 unicast (AFI 1 / SAFI 1), the default address
    // family — it MUST travel in the legacy UPDATE NLRI field, not
    // MP_REACH_NLRI. send_open() advertises only AFI 1 / SAFI 133 (FlowSpec),
    // so a conforming peer would reject/ignore an MP_REACH for an
    // unadvertised SAFI. The withdraw path already uses the legacy Withdrawn
    // Routes field; announce now mirrors it (legacy NLRI field).
    // RS-AUD-018: NEXT_HOP is a mandatory well-known attribute for eBGP
    // UPDATEs; RTBH announce must carry it (RFC 7999 default 0.0.0.0;
    // configurable via bgp.rtbh_next_hop for upstreams following the
    // RFC 5635 192.0.2.1 practice).
    let path_attrs = encode_attrs(&[origin, as_path, next_hop, communities_attr])?;
    let mut nlri = Vec::with_capacity(5);
    nlri.push(32u8); // /32 prefix length
    nlri.extend_from_slice(&v4.octets());
    // marker(16) + length(2) + type(1) + withdrawn_len(2) + attr_len(2) + attrs + nlri
    let total = 23usize + path_attrs.len() + nlri.len();
    let length = u16::try_from(total)
        .map_err(|_| crate::BgpError::Session(format!("RTBH UPDATE too large: {total}")))?;
    if length > 4096 {
        return Err(crate::BgpError::Session(format!(
            "RTBH UPDATE too large: {length}"
        )));
    }
    let mut buf = Vec::with_capacity(length as usize);
    buf.extend_from_slice(&[0xFFu8; 16]);
    buf.extend_from_slice(&length.to_be_bytes());
    buf.push(2); // UPDATE
    buf.extend_from_slice(&0u16.to_be_bytes()); // withdrawn routes
    buf.extend_from_slice(&crate::len_u16(path_attrs.len(), "RTBH path attributes")?.to_be_bytes());
    buf.extend_from_slice(&path_attrs);
    buf.extend_from_slice(&nlri); // legacy NLRI field
    Ok(buf)
}

/// Withdraw a previously announced RTBH /32 — the inverse of [`announce_rtbh`].
///
/// Emits an UPDATE whose Withdrawn Routes field carries the /32 NLRI and an
/// empty path-attributes field, so the peer removes the blackhole when a block
/// expires. `local_asn`/`peer_asn` are accepted for signature symmetry with the
/// announce path; a withdraw carries no AS_PATH.
pub fn withdraw_rtbh(ip: &str, _local_asn: u16, _peer_asn: u16) -> Result<Vec<u8>> {
    let ipaddr: std::net::IpAddr = ip.parse()?;
    let v4 = match ipaddr {
        std::net::IpAddr::V4(v4) => v4,
        std::net::IpAddr::V6(_) => return Err(crate::BgpError::InvalidPrefixLen(129)),
    };
    let mut nlri = Vec::with_capacity(5);
    nlri.push(32u8); // /32 prefix length
    nlri.extend_from_slice(&v4.octets());
    let wr_len = crate::len_u16(nlri.len(), "withdrawn routes")?;
    // marker(16)+len(2)+type(1) + withdrawn_len(2)+withdrawn + attr_len(2)+attrs(0)
    let total = 23usize + nlri.len();
    let length = u16::try_from(total)
        .map_err(|_| crate::BgpError::Session(format!("RTBH withdraw too large: {total}")))?;
    if length > 4096 {
        return Err(crate::BgpError::Session(format!(
            "RTBH withdraw too large: {length}"
        )));
    }
    let mut buf = Vec::with_capacity(length as usize);
    buf.extend_from_slice(&[0xFFu8; 16]);
    buf.extend_from_slice(&length.to_be_bytes());
    buf.push(2); // UPDATE
    buf.extend_from_slice(&wr_len.to_be_bytes());
    buf.extend_from_slice(&nlri);
    buf.extend_from_slice(&0u16.to_be_bytes()); // no path attributes
    Ok(buf)
}

/// RTBH verification: check if UPDATE has BLACKHOLE + NO_EXPORT communities
pub fn verify_rtbh_communities(communities: &[Vec<u8>]) -> bool {
    // Must have at least 2 communities (BLACKHOLE + NO_EXPORT)
    if communities.len() < 2 {
        return false;
    }

    // Check for 65535:666 (BLACKHOLE) — ASN=0xFFFF, Value=0x029A → bytes [0xFF, 0xFF, 0x02, 0x9A]
    let has_blackhole = communities
        .iter()
        .any(|c| c.len() >= 4 && c[0] == 0xFF && c[1] == 0xFF && c[2] == 0x02 && c[3] == 0x9A);

    // Check for 65535:65281 (0xFFFF:0xFF01 = NO_EXPORT)
    let has_no_export = communities
        .iter()
        .any(|c| c.len() >= 4 && c[0] == 0xFF && c[1] == 0xFF && c[2] == 0xFF && c[3] == 0x01);

    has_blackhole && has_no_export
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn withdraw_rtbh_encodes_update_with_withdrawn_32() {
        let buf = withdraw_rtbh("192.0.2.1", 65001, 65002).unwrap();
        // marker(16) + length(2) + type(1) + withdrawn_len(2) + /32(5) + attr_len(2)
        assert_eq!(buf.len(), 28);
        assert_eq!(buf[16..18], (28u16).to_be_bytes(), "length field");
        assert_eq!(buf[18], 2, "UPDATE type");
        assert_eq!(buf[19..21], (5u16).to_be_bytes(), "withdrawn routes len");
        assert_eq!(&buf[21..26], &[32, 192, 0, 2, 1], "withdrawn /32 NLRI");
        assert_eq!(buf[26..28], (0u16).to_be_bytes(), "empty path attributes");
    }

    #[test]
    fn announce_and_withdraw_reject_ipv6() {
        assert!(announce_rtbh("2001:db8::1", 1, 2, std::net::Ipv4Addr::UNSPECIFIED).is_err());
        assert!(withdraw_rtbh("2001:db8::1", 1, 2).is_err());
    }

    #[test]
    fn announce_rtbh_uses_legacy_nlri_field() {
        // B2-14: RTBH is IPv4 unicast (default AFI 1 / SAFI 1) and must NOT
        // be wrapped in MP_REACH_NLRI (send_open advertises only SAFI 133).
        let buf =
            announce_rtbh("192.0.2.1", 65001, 65002, std::net::Ipv4Addr::UNSPECIFIED).unwrap();
        assert_eq!(buf[18], 2, "UPDATE type");
        assert_eq!(buf[19..21], (0u16).to_be_bytes(), "withdrawn routes len 0");
        let attr_len = u16::from_be_bytes([buf[21], buf[22]]) as usize;
        assert_eq!(attr_len, buf.len() - 23 - 5, "attr_len covers attrs only");
        assert_eq!(
            &buf[buf.len() - 5..],
            &[32, 192, 0, 2, 1],
            "legacy NLRI /32"
        );
    }
}
