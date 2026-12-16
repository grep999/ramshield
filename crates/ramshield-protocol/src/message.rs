use ramshield_types::L7Metadata;
use serde::{Deserialize, Serialize};

/// Protocol version for compatibility checks.
pub const PROTOCOL_VERSION: u16 = 1;

/// Top-level message envelope with version field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub version: u16,
    pub body: Body,
}

impl Message {
    pub fn new(body: Body) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            body,
        }
    }

    pub fn request(req: Request) -> Self {
        Self::new(Body::Request(req))
    }

    pub fn response(resp: Response) -> Self {
        Self::new(Body::Response(resp))
    }
}

/// Message body: either a request or response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Body {
    Request(Request),
    Response(Response),
}

/// Client-to-server requests.
/// Wire format: internally-tagged JSON (`{"type":"check_ip",...}`) — matches
/// deployed CLIs. Field names are part of the contract.
/// `deny_unknown_fields` turns field typos (e.g. `ttl_seconds` vs `ttl_secs`)
/// into loud parse errors instead of silently dropping the TTL (which produced
/// a permanent block). Verified against all in-repo senders (cli.rs, README,
/// docs examples) — none send unknown fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    CheckIp {
        ip: String,
    },
    BlockIp {
        ip: String,
        reason: String,
        ttl_secs: Option<u64>,
    },
    BlockCidr {
        cidr: String,
        reason: String,
        ttl_secs: Option<u64>,
    },
    UnblockIp {
        ip: String,
    },
    UnblockCidr {
        cidr: String,
    },
    GetIpStats {
        ip: String,
    },
    GetStats,
    GetStatus,
    ReportConnection {
        ip: String,
        bytes: u64,
        status_code: u16,
        proto_fp: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        l7: Option<L7Metadata>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        http_request: Option<String>,
    },
    ReportConnections {
        events: Vec<ConnectionReport>,
    },
    Flush,
    /// Discovery subsystem aggregate summary (read-only, F-05). Aggregate
    /// only: a full snapshot exceeds the 1 MB IPC frame cap at 90-day
    /// horizons; per-hour detail is deferred until a paged variant is needed.
    GetDiscoverySummary,
}

impl Request {
    /// Does this request mutate enforcement state?
    ///
    /// This is the single source of truth for the mutating set. The IPC
    /// authorization table (`src/ipc/server/auth.rs`) requires at least
    /// `Operator` for exactly these variants, and the unauthenticated-path
    /// gate refuses them outright. Keeping the classification here — in the
    /// protocol crate, next to the enum — means the wire contract and the
    /// policy cannot drift apart. The dependency runs one way: the role
    /// table in `src/ipc/server/auth.rs` is derived from this list, not the
    /// other way round.
    pub fn is_mutation(&self) -> bool {
        matches!(
            self,
            Request::BlockIp { .. }
                | Request::BlockCidr { .. }
                | Request::UnblockIp { .. }
                | Request::UnblockCidr { .. }
                | Request::Flush
        )
    }
}

/// Server-to-client responses.
/// Wire format: internally-tagged JSON, same convention as Request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// Discovery aggregate summary (read-only, F-05). Bounded: top services
    /// by observed bytes, capped at 64 entries to fit any frame budget.
    DiscoverySummary {
        enabled: bool,
        observation_days: u16,
        observations_accepted: u64,
        observations_too_old: u64,
        oldest_hour: Option<u64>,
        newest_hour: Option<u64>,
        hours_summarized: usize,
        /// Top services by total observed bytes: (service_id_hex, bytes).
        top_services: Vec<(String, u64)>,
    },
    IpStatus {
        ip: String,
        blocked: bool,
        threat: f32,
        ewma_rps: f64,
        reason: Option<String>,
    },
    Ok {
        message: String,
        /// Optional state payload (src addition — skip when absent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<String>,
    },
    BatchOk {
        accepted: u32,
        rejected: u32,
    },
    Error {
        code: u32,
        message: String,
    },
    Stats(Stats),
    IpDetail(IpDetail),
}

/// Connection report for batch ingestion.
///
/// `ip` is a typed `IpAddr`, not a `String` (RAM-for-CPU item 2): serde
/// renders it as the same wire string, but the per-event path no longer
/// mallocs a String, parses it, and frees it — 4-byte copy instead.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConnectionReport {
    pub ip: std::net::IpAddr,
    pub bytes: u64,
    pub status_code: u16,
    pub proto_fp: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l7: Option<L7Metadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_request: Option<String>,
}

/// Global statistics.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Stats {
    pub ips_tracked: usize,
    pub blocked: u64,
    pub ram_bytes: usize,
    pub ram_limit_mb: usize,
    pub uptime_secs: u64,
    pub evictions: u64,
}

/// Per-IP detail.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IpDetail {
    pub ip: String,
    pub count: u64,
    pub ewma_rps: f64,
    pub threat: f32,
    pub state: String,
    pub bytes_in: u64,
    pub first_seen_s: u64,
    pub last_seen_s: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_version_roundtrip() {
        let msg = Message::request(Request::GetStatus);
        let bytes = serde_json::to_vec(&msg).expect("serialize");
        let back: Message = serde_json::from_slice(&bytes).expect("deserialize");
        assert_eq!(back, msg, "serialize/deserialize must round-trip");
        assert_eq!(back.version, PROTOCOL_VERSION);
    }

    /// Item 2 wire contract: `ip` became a typed IpAddr, so the JSON bytes
    /// must stay byte-identical to the old String field — existing clients
    /// (README example, bench scripts) keep working with zero changes.
    #[test]
    fn connection_report_wire_format_unchanged() {
        let json = r#"{"ip":"198.51.100.7","bytes":42,"status_code":200,"proto_fp":9}"#;
        let r: ConnectionReport = serde_json::from_str(json).unwrap();
        assert_eq!(r.ip.to_string(), "198.51.100.7");
        assert_eq!(serde_json::to_string(&r).unwrap(), json);
        // Malformed IPs are a serde error at parse time (frame rejected),
        // no longer a per-event String::parse in the server loop.
        assert!(
            serde_json::from_str::<ConnectionReport>(
                r#"{"ip":"999.1.1.1","bytes":0,"status_code":0,"proto_fp":0}"#
            )
            .is_err()
        );
    }
}
