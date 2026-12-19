use crate::{BgpError, Result};
use std::net::{IpAddr, Ipv4Addr};

/// BGP configuration — runtime knobs for the standalone speaker
#[derive(Clone)]
pub struct BgpConfig {
    /// Local AS number
    pub local_asn: u16,
    /// Peer AS number
    pub peer_asn: u16,
    /// Peer IP address
    pub peer_ip: IpAddr,
    /// Peer port (179 by default)
    pub peer_port: u16,
    /// Local speaker's assigned unicast IPv4 BGP Identifier (required).
    pub router_id: u32,
    /// Hold time in seconds (default 90)
    pub hold_time: u16,
    /// Keepalive interval in seconds (default hold/3)
    pub keepalive_time: u16,
    /// NEXT_HOP carried in RTBH announces. RFC 7999 default 0.0.0.0;
    /// upstreams following RFC 5635 practice set 192.0.2.1.
    pub rtbh_next_hop: std::net::Ipv4Addr,
    /// F-008: operator-authorized RTBH prefixes. A blocked IPv4 is announced
    /// only when inside one of them; an EMPTY list announces nothing, so
    /// destination-blackhole announcements are strictly opt-in per prefix.
    /// A source-IP block and a destination discard are different policies;
    /// this list is what separates them.
    pub rtbh_authorized_prefixes: Vec<ramshield_types::IpNetwork>,
    /// F-008: upper bound on simultaneous RTBH announcements (churn guard).
    /// Blocks beyond the cap are not announced (withdrawals still flow).
    pub max_rtbh_announcements: usize,
    /// Maximum reconnect attempts (default 10)
    pub max_reconnect_attempts: u8,
    /// EXPERIMENTAL: appends a private 32-byte HMAC tag after every BGP PDU.
    /// This is NOT TCP-MD5 or TCP-AO and will not interoperate with a
    /// standard BGP peer. Leave unset unless both ends run RamShield.
    pub experimental_peer_shared_key: Option<Vec<u8>>,
}

/// Secret bytes stay out of logs and panic messages.
impl std::fmt::Debug for BgpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BgpConfig")
            .field("local_asn", &self.local_asn)
            .field("peer_asn", &self.peer_asn)
            .field("peer_ip", &self.peer_ip)
            .field("peer_port", &self.peer_port)
            .field("router_id", &self.router_id)
            .field("hold_time", &self.hold_time)
            .field("keepalive_time", &self.keepalive_time)
            .field("max_reconnect_attempts", &self.max_reconnect_attempts)
            .field(
                "experimental_peer_shared_key",
                &self
                    .experimental_peer_shared_key
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl BgpConfig {
    pub fn new(local_asn: u16, peer_asn: u16, peer_ip: IpAddr) -> Self {
        let hold_time = 90;
        let keepalive_time = hold_time / 3;
        BgpConfig {
            local_asn,
            peer_asn,
            peer_ip,
            peer_port: 179,
            router_id: 0,
            hold_time,
            keepalive_time,
            rtbh_next_hop: std::net::Ipv4Addr::UNSPECIFIED,
            rtbh_authorized_prefixes: Vec::new(),
            max_rtbh_announcements: 1024,
            max_reconnect_attempts: 10,
            experimental_peer_shared_key: None,
        }
    }

    /// Validate runtime invariants (RFC 4271 hold/keepalive, RFC 6793 ASN 0).
    ///
    /// `local_asn`/`peer_asn` are `u16`, so the RFC 6793 range check reduces
    /// to excluding the reserved value 0.
    pub fn validate(&self) -> Result<()> {
        if self.local_asn == 0 || self.peer_asn == 0 {
            return Err(BgpError::Session("ASN 0 is reserved (RFC 6793)".into()));
        }
        if self.peer_port == 0 {
            return Err(BgpError::Session("peer_port must be non-zero".into()));
        }
        // RFC 4271 §4.2: hold time of 1 or 2 seconds is unacceptable.
        if self.hold_time == 1 || self.hold_time == 2 {
            return Err(BgpError::Session(
                "hold_time 1 or 2 is unacceptable (RFC 4271)".into(),
            ));
        }
        if self.hold_time > 0 && self.keepalive_time > self.hold_time {
            return Err(BgpError::Session("keepalive_time exceeds hold_time".into()));
        }
        // RFC 4271 §4.2/§4.4: hold time 0 disables periodic KEEPALIVEs.
        if self.hold_time == 0 && self.keepalive_time > 0 {
            return Err(BgpError::Session(
                "keepalive_time must be 0 when hold_time is 0 (RFC 4271)".into(),
            ));
        }
        // Chat-audit batch 6 (real finding): these were never checked —
        // the old test masked the gap because its base config was itself
        // invalid (router_id 0), so every row failed on router-id alone.
        // (connect_retry_time/schmitt_* removed with F-80/F-81: dead fields.)
        // RFC 4271 §4.2: the BGP Identifier is the identity of this local
        // speaker, not a value that can be synthesized from its peer or ASN.
        // It must be explicitly configured for both eBGP and iBGP.
        let router_id = Ipv4Addr::from(self.router_id);
        if router_id.is_unspecified() || router_id.is_multicast() || router_id.is_broadcast() {
            return Err(BgpError::Session(
                "BGP requires an explicit locally assigned unicast IPv4 router_id (RFC 4271 §4.2)"
                    .into(),
            ));
        }
        if self
            .experimental_peer_shared_key
            .as_ref()
            .is_some_and(|k| k.is_empty())
        {
            return Err(BgpError::Session(
                "experimental_peer_shared_key must not be empty".into(),
            ));
        }
        Ok(())
    }

    /// Load from TOML string (if toml crate available)
    pub fn from_toml(s: &str) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct TomlConfig {
            local_asn: u16,
            peer_asn: u16,
            peer_ip: String,
            peer_port: Option<u16>,
            router_id: Option<u32>,
            hold_time: Option<u16>,
            keepalive_time: Option<u16>,
            max_reconnect_attempts: Option<u8>,
            experimental_peer_shared_key: Option<String>,
        }

        let toml: TomlConfig =
            toml::from_str(s).map_err(|e| BgpError::Session(format!("toml parse error: {e}")))?;

        let peer_ip: IpAddr = toml.peer_ip.parse().map_err(BgpError::AddrParse)?;

        let mut cfg = Self::new(toml.local_asn, toml.peer_asn, peer_ip);
        if let Some(p) = toml.peer_port {
            cfg.peer_port = p;
        }
        cfg.router_id = toml.router_id.unwrap_or(0);
        if let Some(h) = toml.hold_time {
            cfg.hold_time = h;
        }
        // Explicit keepalive wins; otherwise derive from the hold time.
        cfg.keepalive_time = toml.keepalive_time.unwrap_or(cfg.hold_time / 3);
        if let Some(m) = toml.max_reconnect_attempts {
            cfg.max_reconnect_attempts = m;
        }
        if let Some(k) = toml.experimental_peer_shared_key {
            cfg.experimental_peer_shared_key = Some(hex::decode(k.trim()).map_err(|e| {
                BgpError::Session(format!("bad experimental_peer_shared_key hex: {e}"))
            })?);
        }
        cfg.validate()?;
        Ok(cfg)
    }
}

impl Default for BgpConfig {
    fn default() -> Self {
        Self::new(65001, 174, IpAddr::from([198, 51, 100, 1]))
    }
}

#[cfg(test)]
mod tests {
    use super::BgpConfig;

    #[test]
    fn validate_rejects_invalid_configs() {
        // Chat-audit batch 6: the base must be VALID, so each row fails for
        // its own reason — the old base (router_id 0) let every row pass on
        // the router-id check and masked three missing validations.
        let base = BgpConfig {
            router_id: 0xC000_0201,
            ..BgpConfig::default()
        };
        assert!(
            base.validate().is_ok(),
            "the table's base config must itself be valid"
        );
        let cases: Vec<(&str, BgpConfig, &str)> = vec![
            (
                "zero local ASN",
                BgpConfig {
                    local_asn: 0,
                    ..base.clone()
                },
                "ASN 0 is reserved",
            ),
            (
                "zero peer ASN",
                BgpConfig {
                    peer_asn: 0,
                    ..base.clone()
                },
                "ASN 0 is reserved",
            ),
            (
                "port 0",
                BgpConfig {
                    peer_port: 0,
                    ..base.clone()
                },
                "peer_port must be non-zero",
            ),
            (
                "hold_time 1",
                BgpConfig {
                    hold_time: 1,
                    ..base.clone()
                },
                "unacceptable",
            ),
            (
                "keepalive over hold",
                BgpConfig {
                    hold_time: 30,
                    keepalive_time: 31,
                    ..base.clone()
                },
                "keepalive_time exceeds hold_time",
            ),
            (
                "zero hold with keepalive",
                BgpConfig {
                    hold_time: 0,
                    keepalive_time: 10,
                    ..base.clone()
                },
                "must be 0 when hold_time is 0",
            ),
            (
                "iBGP zero router-id",
                BgpConfig {
                    local_asn: 65001,
                    peer_asn: 65001,
                    router_id: 0,
                    ..base.clone()
                },
                "router_id",
            ),
            (
                "eBGP zero router-id",
                BgpConfig {
                    local_asn: 65001,
                    peer_asn: 174,
                    router_id: 0,
                    ..base.clone()
                },
                "router_id",
            ),
            (
                "multicast router-id",
                BgpConfig {
                    router_id: 0xE000_0001,
                    ..base.clone()
                },
                "router_id",
            ),
            (
                "limited broadcast router-id",
                BgpConfig {
                    router_id: u32::MAX,
                    ..base.clone()
                },
                "router_id",
            ),
            (
                "empty key",
                BgpConfig {
                    experimental_peer_shared_key: Some(Vec::new()),
                    ..base.clone()
                },
                "must not be empty",
            ),
        ];
        for (name, cfg, expected_msg) in cases {
            let err = cfg
                .validate()
                .expect_err(&format!("{name} must be rejected"));
            assert!(
                err.to_string().contains(expected_msg),
                "{name}: rejection must name its rule, got: {err}"
            );
        }
    }

    #[test]
    fn validate_requires_explicit_local_router_id_for_ebgp_and_ibgp() {
        let defaults = BgpConfig::default();
        assert!(defaults.validate().is_err());

        let configured = BgpConfig {
            router_id: 0xC000_0201,
            ..defaults
        };
        assert!(configured.validate().is_ok());

        let ibgp = BgpConfig {
            local_asn: 65001,
            peer_asn: 65001,
            router_id: 0xC000_0201,
            ..configured
        };
        assert!(ibgp.validate().is_ok());
    }

    #[test]
    fn from_toml_rejects_missing_router_id() {
        let config = "local_asn = 65001\npeer_asn = 65002\npeer_ip = \"10.0.0.1\"\n";
        assert!(BgpConfig::from_toml(config).is_err());
    }

    #[test]
    fn from_toml_parses_optional_runtime_knobs() {
        let cfg = BgpConfig::from_toml(
            "local_asn = 65001\npeer_asn = 65002\npeer_ip = \"10.0.0.1\"\nrouter_id = 3221225985\n\
             hold_time = 90\nkeepalive_time = 20\nmax_reconnect_attempts = 3\n",
        )
        .unwrap();
        assert_eq!(cfg.keepalive_time, 20);
        assert_eq!(cfg.max_reconnect_attempts, 3);
    }

    #[test]
    fn from_toml_derives_keepalive_and_validates() {
        let cfg = BgpConfig::from_toml(
            "local_asn = 65001\npeer_asn = 65002\npeer_ip = \"10.0.0.1\"\nrouter_id = 3221225985\nhold_time = 60\n",
        )
        .unwrap();
        assert_eq!(cfg.keepalive_time, 20);

        assert!(
            BgpConfig::from_toml(
                "local_asn = 65001\npeer_asn = 65002\npeer_ip = \"10.0.0.1\"\nrouter_id = 3221225985\nhold_time = 1\n",
            )
            .is_err()
        );
    }
}
