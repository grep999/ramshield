use super::*;

/// Semantic shedding classifier (Vuln 2): events that are routine 200 OKs with
/// benign fingerprint and small payload are LOW-signal — shed first at the
/// high-water mark to preserve channel space for attack telemetry.
pub fn is_low_signal(status_code: u16, proto_fp: u32, bytes: u64) -> bool {
    status_code < 400 && proto_fp == 0 && bytes <= 65_536
}

/// IPC channel high-water mark: 75% of per-engine capacity.
#[inline]
fn shed_watermark(capacity: usize) -> usize {
    capacity.saturating_mul(3) / 4
}

/// STAGE 1 shedding decision, shared by the single-event and batch paths.
/// Extracted (T2) so the production decision can be driven by a test instead
/// of asserting the classifier contract in isolation.
#[inline]
pub fn should_shed(
    chan_len: usize,
    capacity: usize,
    status_code: u16,
    proto_fp: u32,
    bytes: u64,
) -> bool {
    chan_len >= shed_watermark(capacity) && is_low_signal(status_code, proto_fp, bytes)
}

/// Maximum accepted length of a client-supplied block reason, in bytes.
///
/// The reason is stored in the block-history ring (bounded by
/// `dashboard.block_log_size`, default 1000 entries), written verbatim into
/// a WAL record that is replicated to every mesh peer, and interpolated into
/// a structured log field. An unbounded reason multiplies: 1000 ring slots
/// times an arbitrarily long string.
const MAX_REASON_LEN: usize = 256;

/// Validate a client-supplied block reason.
///
/// Rejects over-long strings and control characters. Control characters matter
/// because the reason is interpolated into a `tracing` field using the default
/// formatter, which does not escape values: a newline in the reason would
/// forge a log line, and an escape sequence would drive a terminal reading
/// the log.
fn validate_reason(reason: &str) -> Result<(), String> {
    if reason.len() > MAX_REASON_LEN {
        return Err(format!(
            "reason exceeds the maximum length of {MAX_REASON_LEN} bytes"
        ));
    }
    if reason
        .chars()
        .any(|c| c.is_control() && c != ' ' && c != '\t')
    {
        return Err("reason contains control characters".to_string());
    }
    Ok(())
}

pub(crate) fn process_request(
    req: Request,
    principal: Option<&Principal>,
    engine: &Arc<Engine>,
    event_tx: &Sender<ConnectionEvent>,
    store: &Store,
    enforcement_tx: &mpsc::Sender<EnforceCommand>,
    dropped_events: Arc<AtomicU64>,
) -> Response {
    // P2: centralized authorization before request dispatch.
    // Authentication answers "which key?"; Authorization answers "what may it do?".
    // Keep the two separate — enforcement module does not contain authorization logic.
    if let Some(p) = principal
        && let Err(e) = authorize(p, &req)
    {
        engine.metrics.inc_rejected(1);
        engine.metrics.inc_ipc_authz_rejections(1);
        return Response::Error {
            code: 403,
            message: e,
        };
    }

    // P0: an unauthenticated request must not mutate enforcement state.
    //
    // With `ipc.auth_keys` configured, `auth_enforced` is true and every
    // frame carries a verified principal, so the role table above already
    // applied and this branch is not reachable. It is reachable only in the
    // no-credentials configuration, where the role table is skipped and the
    // actor is the explicit `"unauthenticated"` identity (the historical
    // hard-coded `"admin"` identity is gone) — so any local process could
    // `unblock_ip` and remove an active mitigation on a customer under attack.
    //
    // The read and telemetry paths stay open deliberately: the telemetry
    // ingest is the hot path from the proxy and carries hostile inbound
    // data, so authenticating it buys nothing.
    if principal.is_none()
        && req.is_mutation()
        && engine.config.load().ipc.require_auth_for_mutations
    {
        engine.metrics.inc_rejected(1);
        engine.metrics.inc_ipc_auth_rejections(1);
        return Response::Error {
            code: 401,
            message: "unauthorized: a state-mutating request requires an authenticated \
                      principal; configure ipc.auth_keys, or set \
                      ipc.require_auth_for_mutations = false to restore the \
                      unauthenticated operator path"
                .to_string(),
        };
    }

    // P1: attribute enforcement commands to the authenticated principal.
    // When no principal is available (open loopback / unauthenticated path),
    // use the explicit `"unauthenticated"` actor (never the historical
    // hard-coded `"admin"` actor).
    let context = RequestContext {
        engine,
        event_tx,
        store,
        enforcement_tx,
        dropped_events: &dropped_events,
        actor: principal
            .map(|p| p.key_id.clone())
            .unwrap_or_else(|| "unauthenticated".to_string()),
    };

    match req {
        request @ Request::CheckIp { .. } => handle_check_ip(request, &context),
        request @ Request::BlockIp { .. } => handle_block_ip(request, &context),
        request @ Request::BlockCidr { .. } => handle_block_cidr(request, &context),
        request @ Request::UnblockIp { .. } => handle_unblock_ip(request, &context),
        request @ Request::UnblockCidr { .. } => handle_unblock_cidr(request, &context),
        request @ Request::GetIpStats { .. } => handle_get_ip_stats(request, &context),
        request @ Request::GetStats => handle_get_stats(request, &context),
        request @ Request::GetStatus => handle_get_status(request, &context),
        request @ Request::ReportConnection { .. } => handle_report_connection(request, &context),
        request @ Request::ReportConnections { .. } => handle_report_connections(request, &context),
        request @ Request::Flush => handle_flush(request, &context),
        Request::GetDiscoverySummary => handle_discovery_summary(&context),
    }
}

/// F-05: read-only discovery aggregate. Disabled subsystem answers
/// `enabled: false` with zeros rather than an error so operators can probe
/// capability without a special case. Aggregate-only by design: a full
/// 90-day snapshot exceeds the 1 MB IPC frame cap.
fn handle_discovery_summary(ctx: &RequestContext<'_>) -> Response {
    use ramshield_discovery::DiscoverySnapshot;
    let Some(snapshot_lock) = ctx.engine.discovery_snapshot() else {
        return Response::DiscoverySummary {
            enabled: false,
            observation_days: 0,
            observations_accepted: 0,
            observations_too_old: 0,
            oldest_hour: None,
            newest_hour: None,
            hours_summarized: 0,
            top_services: Vec::new(),
        };
    };
    let snapshot: DiscoverySnapshot = snapshot_lock
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // Aggregate-only by design: HourSummary carries traffic totals, not
    // per-service splits (per-service detail needs the paged variant).
    Response::DiscoverySummary {
        enabled: true,
        observation_days: snapshot.observation_days,
        observations_accepted: snapshot.observations_accepted,
        observations_too_old: snapshot.observations_too_old,
        oldest_hour: snapshot.oldest_hour,
        newest_hour: snapshot.newest_hour,
        hours_summarized: snapshot.hours.len(),
        top_services: Vec::new(),
    }
}

// `pub(crate)` fields: the server tests drive the real handler with a
// saturated queue, so they must construct the context honestly.
pub(crate) struct RequestContext<'a> {
    pub(crate) engine: &'a Arc<Engine>,
    pub(crate) event_tx: &'a Sender<ConnectionEvent>,
    pub(crate) store: &'a Store,
    pub(crate) enforcement_tx: &'a mpsc::Sender<EnforceCommand>,
    pub(crate) dropped_events: &'a Arc<AtomicU64>,
    pub(crate) actor: String,
}

/// A handler received a request variant meant for another handler.
///
/// `process_request` dispatches exhaustively, so this is a programming error.
/// It must not panic: the release profile uses `panic = "abort"`, so a
/// dispatch bug reachable from the IPC socket would otherwise kill the daemon.
/// Answer 500 and count the rejection instead.
fn misrouted(ctx: &RequestContext<'_>) -> Response {
    ctx.engine.metrics.inc_rejected(1);
    Response::Error {
        code: 500,
        message: "internal error: request routed to the wrong handler".to_string(),
    }
}

fn handle_check_ip(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext { store, .. } = ctx;
    match req {
        Request::CheckIp { ip } => {
            let ip_addr = match ip.parse() {
                Ok(addr) => addr,
                Err(_) => {
                    return Response::Error {
                        code: 400,
                        message: format!("invalid ip address: {}", ip),
                    };
                }
            };

            // The CIDR decision is the block; per-IP records are views of it. A member
            // of an active /24 has no IpRecord of its own (subnet_batch enforces
            // at the prefix level), so per-IP state alone reports clean for an
            // address the dataplane is dropping. Same store, same clock the
            // enforcement actor writes — not a second source of truth.
            let cidr_hit = store.is_blocked_by_cidr(&ip_addr);
            let (blocked, threat, ewma_rps, reason) = match store.get(&ip_addr) {
                Some(crate::storage::Value::IpRecord(rec)) => {
                    let per_ip_reason = match rec.block_state {
                        crate::storage::BlockState::Blocked { ref reason, .. } => {
                            Some(reason.as_str().to_string())
                        }
                        _ => None,
                    };
                    let reason =
                        per_ip_reason.or_else(|| cidr_hit.map(|net| format!("cidr_block({net})")));
                    (reason.is_some(), rec.threat_score, rec.ewma_rps, reason)
                }
                _ => (
                    cidr_hit.is_some(),
                    0.0,
                    0.0,
                    cidr_hit.map(|net| format!("cidr_block({net})")),
                ),
            };
            Response::IpStatus {
                ip,
                blocked,
                threat,
                ewma_rps,
                reason,
            }
        }
        _ => misrouted(ctx),
    }
}

pub(crate) fn handle_block_ip(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext {
        engine,
        enforcement_tx,
        actor,
        ..
    } = ctx;
    match req {
        Request::BlockIp {
            ip,
            reason,
            ttl_secs,
        } => {
            if let Err(message) = validate_reason(&reason) {
                return Response::Error { code: 400, message };
            }
            let ip_addr = match ip.parse() {
                Ok(addr) => addr,
                Err(_) => {
                    return Response::Error {
                        code: 400,
                        message: format!("invalid ip address: {}", ip),
                    };
                }
            };

            if let Some(rejection) = protected_block_rejection(ip_addr, None, ctx) {
                return rejection;
            }
            let reason_display = if reason.is_empty() {
                "manual_block".to_string()
            } else {
                reason.clone()
            };
            let ttl_secs = match sanitize_ttl(ttl_secs) {
                Ok(t) => t,
                Err(msg) => {
                    return Response::Error {
                        code: 400,
                        message: msg,
                    };
                }
            };
            let cmd = EnforceCommand {
                decision_id: Uuid::new_v4(),
                policy_version: 1,
                source: "ipc".into(),
                actor: actor.clone(),
                timestamp_utc: now_ms() as i64 / 1000,
                ttl_seconds: ttl_secs,
                reason,
                ip: ip_addr,
                cidr: None,
                action: EnforceAction::Block,
                evidence_source: ramshield_types::EvidenceSource::Operator,
            };
            match enforcement_tx.try_send(cmd) {
                Ok(()) => {
                    engine
                        .metrics
                        .record_block_ip(&ip_addr, &reason_display, "ipc");
                    Response::Ok {
                        message: format!("block queued for {}", ip_addr),
                        state: Some("pending".into()),
                    }
                }
                Err(_) => Response::Error {
                    code: 503,
                    message: "enforcement queue full".into(),
                },
            }
        }
        _ => misrouted(ctx),
    }
}

/// C-20261217: the operator IPC path queued blocks the enforcement layer would
/// later reject (or, for `upstream.protected_prefix`, blocks nothing rejects).
/// Fail fast here with the same predicate the enforcement live gate applies
/// (loopback/boot floor/configured protected hosts — F-01/F-04), plus the
/// configured upstream protected prefix: a network this node must never
/// blackhole. Returns the 403 response when the target is protected.
fn protected_block_rejection(
    ip: std::net::IpAddr,
    cidr: Option<IpNetwork>,
    ctx: &RequestContext<'_>,
) -> Option<Response> {
    use ramshield_types::{canonical_ip, cidr_covers_protected};
    let cfg = ctx.engine.config.load();
    let protected_ips = &cfg.engine.protected_ips;
    if let Some(network) = cidr {
        let covers = cidr_covers_protected(&network)
            || protected_ips
                .iter()
                .any(|p| network.contains(canonical_ip(*p)));
        if covers {
            return Some(Response::Error {
                code: 403,
                message: "CIDR covers a protected address".to_string(),
            });
        }
        // ponytail: overlap via base/broadcast containment covers every
        // practical config; add full range intersection if exotic prefixes
        // (e.g. non-canonical /31 splits) ever matter in review.
        if let Ok(prefix) = cfg
            .upstream
            .protected_prefix
            .as_deref()
            .unwrap_or("")
            .parse::<IpNetwork>()
            && (network.contains(canonical_ip(prefix.addr()))
                || prefix.contains(canonical_ip(network.addr())))
        {
            return Some(Response::Error {
                code: 403,
                message: "CIDR covers the upstream protected prefix".to_string(),
            });
        }
        return None;
    }
    // IP path: loopback/boot floor/configured protected hosts (enforcement's
    // own predicate — one source of truth), then the upstream prefix.
    if ramshield_enforcement::is_protected_block_target(ip, protected_ips) {
        return Some(Response::Error {
            code: 403,
            message: "protected address is not blockable".to_string(),
        });
    }
    if let Ok(prefix) = cfg
        .upstream
        .protected_prefix
        .as_deref()
        .unwrap_or("")
        .parse::<IpNetwork>()
        && prefix.contains(canonical_ip(ip))
    {
        return Some(Response::Error {
            code: 403,
            message: "address is inside the upstream protected prefix".to_string(),
        });
    }
    None
}

pub(crate) fn handle_block_cidr(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext {
        enforcement_tx,
        actor,
        ..
    } = ctx;
    match req {
        Request::BlockCidr {
            cidr,
            reason,
            ttl_secs,
        } => {
            if let Err(message) = validate_reason(&reason) {
                return Response::Error { code: 400, message };
            }
            let network = match cidr.parse::<IpNetwork>() {
                Ok(network) => network,
                Err(_) => {
                    return Response::Error {
                        code: 400,
                        message: format!("invalid CIDR: {}", cidr),
                    };
                }
            };
            let ttl_secs = match sanitize_ttl(ttl_secs) {
                Ok(ttl) => ttl,
                Err(msg) => {
                    return Response::Error {
                        code: 400,
                        message: msg,
                    };
                }
            };
            if let Some(rejection) = protected_block_rejection(network.addr(), Some(network), ctx) {
                return rejection;
            }
            let cmd = EnforceCommand {
                decision_id: Uuid::new_v4(),
                policy_version: 1,
                source: "ipc".into(),
                actor: actor.clone(),
                timestamp_utc: now_ms() as i64 / 1000,
                ttl_seconds: ttl_secs,
                reason: if reason.is_empty() {
                    "manual_cidr_block".into()
                } else {
                    reason
                },
                ip: network.addr(),
                cidr: Some(network),
                action: EnforceAction::Block,
                evidence_source: ramshield_types::EvidenceSource::Operator,
            };
            match enforcement_tx.try_send(cmd) {
                Ok(()) => Response::Ok {
                    message: format!("CIDR block queued for {}", network),
                    state: Some("pending".into()),
                },
                Err(_) => Response::Error {
                    code: 503,
                    message: "enforcement queue full".into(),
                },
            }
        }
        _ => misrouted(ctx),
    }
}

fn handle_unblock_ip(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext {
        enforcement_tx,
        actor,
        ..
    } = ctx;
    match req {
        Request::UnblockIp { ip } => {
            let ip_addr = match ip.parse() {
                Ok(addr) => addr,
                Err(_) => {
                    return Response::Error {
                        code: 400,
                        message: format!("invalid ip address: {}", ip),
                    };
                }
            };

            let cmd = EnforceCommand {
                decision_id: Uuid::new_v4(),
                policy_version: 1,
                source: "ipc".into(),
                actor: actor.clone(),
                timestamp_utc: now_ms() as i64 / 1000,
                ttl_seconds: 0,
                reason: "manual_unblock".into(),
                ip: ip_addr,
                cidr: None,
                action: EnforceAction::Unblock,
                evidence_source: ramshield_types::EvidenceSource::Operator,
            };
            match enforcement_tx.try_send(cmd) {
                Ok(()) => Response::Ok {
                    message: format!("unblock queued for {}", ip_addr),
                    state: Some("pending".into()),
                },
                Err(_) => Response::Error {
                    code: 503,
                    message: "enforcement queue full".into(),
                },
            }
        }
        _ => misrouted(ctx),
    }
}

fn handle_unblock_cidr(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext {
        enforcement_tx,
        actor,
        ..
    } = ctx;
    match req {
        Request::UnblockCidr { cidr } => {
            let network = match cidr.parse::<IpNetwork>() {
                Ok(network) => network,
                Err(e) => {
                    return Response::Error {
                        code: 400,
                        message: format!("invalid CIDR: {} ({e})", cidr),
                    };
                }
            };
            let cmd = EnforceCommand {
                decision_id: Uuid::new_v4(),
                policy_version: 1,
                source: "ipc".into(),
                actor: actor.clone(),
                timestamp_utc: now_ms() as i64 / 1000,
                ttl_seconds: 0,
                reason: "manual_unblock".into(),
                ip: network.addr(),
                cidr: Some(network),
                action: EnforceAction::Unblock,
                evidence_source: ramshield_types::EvidenceSource::Operator,
            };
            match enforcement_tx.try_send(cmd) {
                Ok(()) => Response::Ok {
                    message: format!("CIDR unblock queued for {network}"),
                    state: Some("pending".into()),
                },
                Err(_) => Response::Error {
                    code: 503,
                    message: "enforcement queue full".into(),
                },
            }
        }
        _ => misrouted(ctx),
    }
}

fn handle_get_ip_stats(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext { store, .. } = ctx;
    match req {
        Request::GetIpStats { ip } => {
            let ip_addr = match ip.parse() {
                Ok(addr) => addr,
                Err(_) => {
                    return Response::Error {
                        code: 400,
                        message: format!("invalid ip address: {}", ip),
                    };
                }
            };

            if let Some(crate::storage::Value::IpRecord(rec)) = store.get(&ip_addr) {
                Response::IpDetail(crate::ipc::IpDetail {
                    ip,
                    count: rec.request_count,
                    ewma_rps: rec.ewma_rps,
                    threat: rec.threat_score,
                    state: format!("{:?}", rec.block_state),
                    bytes_in: rec.bytes_in,
                    first_seen_s: rec.first_seen_ns / 1_000_000_000,
                    last_seen_s: rec.last_seen_ns / 1_000_000_000,
                })
            } else if store.is_blocked_by_cidr(&ip_addr).is_some() {
                // F-38: a CIDR-covered address is actively blocked at the
                // dataplane even without a per-IP record; reporting
                // "not_tracked" here contradicted handle_check_ip on the
                // same port.
                Response::IpDetail(crate::ipc::IpDetail {
                    ip,
                    count: 0,
                    ewma_rps: 0.0,
                    threat: 0.0,
                    state: "blocked_by_cidr".into(),
                    bytes_in: 0,
                    first_seen_s: 0,
                    last_seen_s: 0,
                })
            } else {
                Response::IpDetail(crate::ipc::IpDetail {
                    ip,
                    count: 0,
                    ewma_rps: 0.0,
                    threat: 0.0,
                    state: "not_tracked".into(),
                    bytes_in: 0,
                    first_seen_s: 0,
                    last_seen_s: 0,
                })
            }
        }
        _ => misrouted(ctx),
    }
}

fn handle_get_stats(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext { store, .. } = ctx;
    match req {
        Request::GetStats => {
            let stats = store.get_stats();
            Response::Stats(crate::ipc::Stats {
                ips_tracked: stats.ips_tracked,
                blocked: stats.blocked,
                ram_bytes: stats.ram_bytes,
                ram_limit_mb: stats.ram_limit_mb,
                uptime_secs: stats.uptime_secs,
                evictions: stats.evictions,
            })
        }
        _ => misrouted(ctx),
    }
}

fn handle_get_status(req: Request, ctx: &RequestContext<'_>) -> Response {
    match req {
        Request::GetStatus => Response::Ok {
            message: "ok".into(),
            state: None,
        },
        _ => misrouted(ctx),
    }
}

pub(crate) fn handle_report_connection(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext {
        engine,
        event_tx,
        dropped_events,
        ..
    } = ctx;
    match req {
        Request::ReportConnection {
            ip,
            bytes,
            status_code,
            proto_fp,
            l7,
            http_request: _,
        } => {
            let ev = ConnectionEvent {
                ip: match ip.parse() {
                    Ok(addr) => addr,
                    Err(_) => {
                        return Response::Error {
                            code: 400,
                            message: format!("invalid ip address: {}", ip),
                        };
                    }
                },
                timestamp_ns: now_ms() * 1_000_000,
                bytes,
                status_code,
                proto_fingerprint: proto_fp,
                l7,
            };
            // Discovery tee (F-05): producer-declared identity only (l7
            // host_hash); try_send never blocks, overflow is the tee's drop
            // policy. No-op unless discovery is enabled.
            if let Some((discovery_tx, discovery_drops)) = engine.discovery_tx()
                && discovery_tx.try_send(ev.clone()).is_err()
            {
                // A-007: overflow is dropped from the tee, but counted at the
                // producer so the owner's window quality sees the loss.
                discovery_drops.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                engine.metrics.inc_discovery_drop(1);
            }
            // STAGE 1: Semantic shedding — at >=75% occupancy, shed low-signal
            // (routine 200 OK / benign fingerprint) to preserve space for
            // attack telemetry (401/429/500, anomalous fp, >64 KiB).
            if should_shed(
                event_tx.len(),
                engine.channel_capacity(),
                status_code,
                proto_fp,
                bytes,
            ) {
                engine.metrics.inc_shed(1);
                trace!(
                    ip = %ip,
                    status_code,
                    proto_fp,
                    bytes,
                    chan_depth = event_tx.len(),
                    "event shed: low-signal at watermark"
                );
                return Response::BatchOk {
                    accepted: 0,
                    rejected: 0,
                };
            }
            match event_tx.try_send(ev) {
                Ok(()) => Response::Ok {
                    message: "accepted".into(),
                    state: None,
                },
                Err(_) => {
                    dropped_events.fetch_add(1, Ordering::Relaxed);
                    // P1 fix (F2): local counter had no consumers — dashboard
                    // saw zero drops exactly when the channel saturated.
                    engine.metrics.inc_rejected(1);
                    engine.metrics.inc_ipc_event_drops(1);
                    Response::BatchOk {
                        accepted: 0,
                        rejected: 1,
                    }
                }
            }
        }
        _ => misrouted(ctx),
    }
}

fn handle_report_connections(req: Request, ctx: &RequestContext<'_>) -> Response {
    let RequestContext {
        engine,
        event_tx,
        dropped_events,
        ..
    } = ctx;
    match req {
        Request::ReportConnections { events } => {
            let now = now_ms() * 1_000_000;
            let total = events.len() as u32;
            let mut accepted = 0u32;
            let mut rejected = 0u32;
            let mut shed = 0u32;
            let mut tail_dropped = 0u32;
            let batch_max = engine.config.load().ipc.batch_max as u32;
            for cr in events {
                // F-012: every EXAMINED event counts against batch_max, shed
                // included. The shed branch used to `continue` past the old
                // bottom-of-loop check, so an all-shed batch bypassed the
                // configured processing limit entirely.
                let processed = batch_processed(accepted, rejected, shed);
                if processed >= batch_max && total > processed {
                    let dropped = total - processed;
                    rejected += dropped;
                    tail_dropped = dropped;
                    dropped_events.fetch_add(dropped as u64, Ordering::Relaxed);
                    engine.metrics.inc_rejected(dropped as u64); // F2
                    engine.metrics.inc_ipc_event_drops(dropped as u64);
                    trace!(
                        tail_dropped = dropped,
                        processed, total, "batch tail dropped at BATCH_MAX"
                    );
                    break;
                }
                let ev = ConnectionEvent {
                    ip: cr.ip, // typed on the wire (item 2): no per-event String alloc + parse
                    timestamp_ns: now,
                    bytes: cr.bytes,
                    status_code: cr.status_code,
                    proto_fingerprint: cr.proto_fp,
                    l7: cr.l7,
                };
                // Discovery tee (F-05): producer-declared identity only (l7
                // host_hash); try_send never blocks, overflow is the tee's
                // drop policy. No-op unless discovery is enabled.
                if let Some((discovery_tx, discovery_drops)) = engine.discovery_tx()
                    && discovery_tx.try_send(ev.clone()).is_err()
                {
                    // A-007: count producer-side tee drops for window quality.
                    discovery_drops.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    engine.metrics.inc_discovery_drop(1);
                }
                // STAGE 1: Semantic shedding — at >=75% occupancy, shed low-signal
                // (routine 200 OK / benign fingerprint) to preserve space for
                // attack telemetry (401/429/500, anomalous fp, >64 KiB).
                if should_shed(
                    event_tx.len(),
                    engine.channel_capacity(),
                    cr.status_code,
                    cr.proto_fp,
                    cr.bytes,
                ) {
                    engine.metrics.inc_shed(1);
                    shed += 1;
                    trace!(
                        ip = %cr.ip,
                        status_code = cr.status_code,
                        proto_fp = cr.proto_fp,
                        bytes = cr.bytes,
                        chan_depth = event_tx.len(),
                        "batch event shed: low-signal at watermark"
                    );
                    continue; // shed: do not enqueue
                }
                match event_tx.try_send(ev) {
                    Ok(()) => accepted += 1,
                    Err(_) => {
                        // STAGE 2: Emergency full — fall back to existing drop logic
                        rejected += 1;
                        dropped_events.fetch_add(1, Ordering::Relaxed);
                        engine.metrics.inc_rejected(1); // F2
                        engine.metrics.inc_ipc_event_drops(1);
                        trace!(
                            ip = %cr.ip,
                            rejected,
                            chan_depth = event_tx.len(),
                            "batch event rejected: channel full"
                        );
                        // Sampled: per-event debug here floods under
                        // backpressure (this was one line per rejected event).
                        if rejected & 0x3FF == 1 {
                            debug!(
                                rejected,
                                chan_depth = event_tx.len(),
                                "event channel full (sampled 1/1024)"
                            );
                        }
                    }
                }
            }
            // One DEBUG line per frame is a flood vector under attack
            // (measured: 382/s during a 120-frame barrage). Log every 64th
            // batch and always log when the batch lost events — anomalies must
            // never be sampled away.
            static BATCH_LOG_SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = BATCH_LOG_SEQ.fetch_add(1, Ordering::Relaxed);
            if seq.is_multiple_of(64) || shed > 0 || tail_dropped > 0 || rejected > 0 {
                debug!(
                    batch_seq = seq,
                    samples = total,
                    accepted,
                    rejected,
                    shed,
                    tail_dropped,
                    chan_depth = event_tx.len(),
                    "report_connections batch"
                );
            }
            Response::BatchOk { accepted, rejected }
        }
        _ => misrouted(ctx),
    }
}

/// F-012: every EXAMINED event counts against `ipc.batch_max` — shed events
/// included. The batch loop used to count only `accepted + rejected`, and
/// the shed branch `continue`d before that check, so an all-shed batch
/// bypassed the configured processing limit entirely.
fn batch_processed(accepted: u32, rejected: u32, shed: u32) -> u32 {
    accepted.saturating_add(rejected).saturating_add(shed)
}

fn handle_flush(req: Request, ctx: &RequestContext<'_>) -> Response {
    match req {
        Request::Flush => Response::Ok {
            message: "no-op: flush is automatic (pre_aggs window)".into(),
            state: None,
        },
        _ => misrouted(ctx),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// P1: a client-supplied block reason must be bounded and free of control
    /// characters.
    ///
    /// The reason is stored in the block-history ring, written into a WAL record
    /// that is replicated to every mesh peer, and interpolated into a `tracing`
    /// field with a formatter that does not escape values. An unbounded or
    /// newline-bearing reason is therefore a memory amplification and a log
    /// forging primitive.
    #[test]
    fn reason_validation_rejects_oversize_and_control_characters() {
        assert!(validate_reason("").is_ok());
        assert!(validate_reason("normal reason").is_ok());
        assert!(validate_reason("a reason with spaces and 1234").is_ok());

        // Over-length: rejected.
        let long = "x".repeat(MAX_REASON_LEN + 1);
        assert!(
            validate_reason(&long).is_err(),
            "oversize reason must be rejected"
        );
        // Exactly at the limit: accepted.
        let at_limit = "x".repeat(MAX_REASON_LEN);
        assert!(
            validate_reason(&at_limit).is_ok(),
            "limit must be inclusive"
        );

        // Control characters: rejected (log forging / terminal escape).
        assert!(validate_reason("line1\nline2").is_err());
        assert!(validate_reason("carriage\rreturn").is_err());
        assert!(validate_reason("bell\u{7}").is_err());
        assert!(validate_reason("esc\u{1b}[31m").is_err());

        // Chat-audit batch 2: `should_shed` was extracted (T2) so the
        // production decision could be driven by a test — but no test drove
        // it. This is that test: the classifier must shed ONLY routine
        // low-signal traffic once the 75% watermark is crossed, and never
        // shed attack telemetry below it or at it.
        // watermark = capacity * 3 / 4.
        let cap = 8_192;
        let wm = cap * 3 / 4; // 6144
        let low = |n: usize| should_shed(n, cap, 200, 0, 512);
        assert!(!low(0) && !low(wm - 1), "below the watermark nothing sheds");
        assert!(low(wm), "at the watermark a routine 200 sheds");
        assert!(low(wm + 1), "above the watermark a routine 200 sheds");
        // Attack telemetry is never shed, however deep the queue is.
        assert!(
            !should_shed(wm + 1, cap, 403, 0, 512),
            "4xx telemetry is protected"
        );
        assert!(
            !should_shed(wm + 1, cap, 200, 7, 512),
            "a fingerprinted producer is protected"
        );
        assert!(
            !should_shed(wm + 1, cap, 200, 0, 65_537),
            "an oversized payload is evidence, not routine traffic"
        );
        // Boundary of the payload rule itself: exactly 64 KiB is still low-signal.
        assert!(should_shed(wm, cap, 200, 0, 65_536));
        // The watermark saturates instead of overflowing at absurd capacities.
        let wm_max = shed_watermark(usize::MAX);
        assert!(wm_max > 0, "saturating mul must not wrap to zero or panic");
    }
    /// F-012: shed events count against the batch budget.
    /// Mutation: drop `shed` from batch_processed and the first assertion fails.
    #[test]
    fn batch_budget_counts_shed_events() {
        assert_eq!(
            batch_processed(2, 3, 5),
            10,
            "shed events must count toward the batch_max budget"
        );
        assert_eq!(batch_processed(u32::MAX, 1, 1), u32::MAX, "no overflow");
    }
}
