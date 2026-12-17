//! Adapter from PSF decisions to BGP wire bytes.
//!
//! RTBH /32 and explicit FlowSpec rules are mapped. FlowSpec is never
//! inferred from a target node; the caller supplies an authorized rule.

use crate::{BgpError, FlowSpecNLRI, Result, announce_rtbh};
use ramshield_bgp_intel::{ActionKind, Decision, Field, Intent};
use std::net::IpAddr;

/// Explicit FlowSpec rule. The adapter never infers ports or prefix from a
/// target node; the caller supplies the authorized rule.
#[derive(Debug, Clone, Copy)]
pub struct FlowRule<'a> {
    pub dest_prefix: &'a str,
    /// Empty means a dest-prefix-only FlowSpec; otherwise UDP source ports.
    pub ports: &'a [u16],
}

/// Map an explicit FlowSpec rule to an NLRI. The decision/intent must match
/// and the intent must be unexpired. The intent's authorized prefix and ports
/// must also match the rule; this prevents reusing an intent for a different
/// or broader FlowSpec rule.
pub fn to_flowspec(
    rule: &FlowRule<'_>,
    decision: &Decision,
    intent: &Intent,
    evidence_hash: &str,
    now: u64,
) -> Result<Option<Vec<u8>>> {
    if intent.is_expired(now) {
        return Err(BgpError::Session("FlowSpec intent expired".into()));
    }
    if !intent.matches_evidence(decision, evidence_hash) {
        return Err(BgpError::Session("FlowSpec intent mismatch".into()));
    }
    // RS-AUD-026: the intent's authorized prefix and ports are REQUIRED for FlowSpec.
    // An intent without bindings cannot authorize any FlowSpec emission.
    let intent_prefix = intent
        .target_prefix
        .as_deref()
        .ok_or_else(|| BgpError::Session("FlowSpec intent has no bound target prefix".into()))?;
    if rule.dest_prefix != intent_prefix {
        return Err(BgpError::Session(format!(
            "FlowSpec dest_prefix {:?} does not match authorized {:?}",
            rule.dest_prefix, intent_prefix
        )));
    }
    let intent_ports = intent
        .target_ports
        .as_deref()
        .ok_or_else(|| BgpError::Session("FlowSpec intent has no bound target ports".into()))?;
    if rule.ports != intent_ports {
        return Err(BgpError::Session(format!(
            "FlowSpec ports {:?} does not match authorized {:?}",
            rule.ports, intent_ports
        )));
    }
    let Some(action) = &decision.action else {
        return Ok(None);
    };
    if action.kind != ActionKind::Flowspec {
        return Ok(None);
    }
    let nlri = if rule.ports.is_empty() {
        FlowSpecNLRI::rtbh_flowspec(rule.dest_prefix)?
    } else {
        FlowSpecNLRI::udp_reflection(rule.dest_prefix, rule.ports)?
    };
    Ok(Some(nlri.encode()?))
}

/// Map a decision to an RTBH UPDATE. Returns `Ok(None)` when the decision
/// is not an authorized RTBH action. An expired or mismatched intent is an
/// error; the adapter never emits without a valid intent.
// ponytail: 8 args after adding the RTBH next-hop knob; group into a params
// struct only when F-09's packet-metadata struct lands.
#[allow(clippy::too_many_arguments)]
pub fn to_rtbh(
    field: &Field,
    decision: &Decision,
    intent: &Intent,
    evidence_hash: &str,
    local_asn: u16,
    peer_asn: u16,
    rtbh_next_hop: std::net::Ipv4Addr,
    now: u64,
) -> Result<Option<Vec<u8>>> {
    if intent.is_expired(now) {
        return Err(BgpError::Session("RTBH intent expired".into()));
    }
    if !intent.matches_evidence(decision, evidence_hash) {
        return Err(BgpError::Session("RTBH intent mismatch".into()));
    }
    let Some(action) = &decision.action else {
        return Ok(None);
    };
    if action.kind != ActionKind::Rtbh {
        return Ok(None);
    }
    let Some(target) = action.target else {
        return Ok(None);
    };
    let node = field
        .nodes
        .get(target)
        .ok_or_else(|| BgpError::Session("RTBH target node missing".into()))?;
    // The intent authorized a specific prefix; the mutable node index must
    // not have drifted to a different prefix since then.
    let Some(bound_prefix) = intent.target_prefix.as_deref() else {
        return Err(BgpError::Session(
            "RTBH intent has no bound target prefix".into(),
        ));
    };
    if bound_prefix != node.prefix {
        return Err(BgpError::Session(format!(
            "RTBH target prefix changed: intent bound {bound_prefix}, node is {}",
            node.prefix
        )));
    }
    let (ip, len) = match node.prefix.split_once('/') {
        Some((ip, len)) => (
            ip,
            len.parse::<u8>()
                .map_err(|_| BgpError::Session(format!("bad RTBH prefix length: {len}")))?,
        ),
        None => (node.prefix.as_str(), 32),
    };
    if len != 32 {
        return Err(BgpError::Session(format!(
            "RTBH adapter requires /32, got /{len}"
        )));
    }
    let addr: IpAddr = ip
        .parse()
        .map_err(|_| BgpError::Session(format!("bad RTBH address: {ip}")))?;
    let IpAddr::V4(v4) = addr else {
        return Err(BgpError::Session("RTBH adapter is IPv4-only".into()));
    };
    Ok(Some(announce_rtbh(
        &v4.to_string(),
        local_asn,
        peer_asn,
        rtbh_next_hop,
    )?))
}
