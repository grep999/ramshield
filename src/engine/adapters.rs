// Discovery → EnforceCommand adapter.
// ponytail: IP parsing tolerant — invalid source IP rejected by caller (enforce_inner).
pub fn discovery_to_enforce_command(
    node_id: u32,
    ip: std::net::IpAddr,
    ttl_seconds: u64,
    decision_id: uuid::Uuid,
    policy_version: u64,
) -> ramshield_types::EnforceCommand {
    let now_utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    ramshield_types::EnforceCommand {
        decision_id,
        policy_version,
        source: "discovery".to_string(),
        actor: format!("node-{}", node_id),
        timestamp_utc: now_utc,
        ttl_seconds,
        reason: "discovery signal".to_string(),
        ip,
        cidr: None,
        action: ramshield_types::EnforceAction::Block,
        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
    }
}

// BGP intelligence → EnforceCommand adapter.
// ponytail: single intent → single Ban command; batching at caller if needed.
pub fn bgp_to_enforce_command(
    node_id: u32,
    ip: std::net::IpAddr,
    ttl_seconds: u64,
    decision_id: uuid::Uuid,
    policy_version: u64,
) -> ramshield_types::EnforceCommand {
    let now_utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    ramshield_types::EnforceCommand {
        decision_id,
        policy_version,
        source: "bgp".to_string(),
        actor: format!("node-{}", node_id),
        timestamp_utc: now_utc,
        ttl_seconds,
        reason: "bgp intent".to_string(),
        ip,
        cidr: None,
        action: ramshield_types::EnforceAction::Block,
        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_to_enforce_command_uses_discovery_source() {
        let cmd =
            discovery_to_enforce_command(1, "10.0.0.1".parse().unwrap(), 5, uuid::Uuid::nil(), 1);
        assert_eq!(cmd.source, "discovery");
        assert!(matches!(cmd.action, ramshield_types::EnforceAction::Block));
        assert_eq!(cmd.ttl_seconds, 5);
        assert_eq!(cmd.decision_id, uuid::Uuid::nil());
    }

    #[test]
    fn bgp_to_enforce_command_uses_bgp_source() {
        let cmd = bgp_to_enforce_command(1, "10.0.0.2".parse().unwrap(), 60, uuid::Uuid::nil(), 1);
        assert_eq!(cmd.source, "bgp");
        assert_eq!(cmd.ttl_seconds, 60);
    }
}
